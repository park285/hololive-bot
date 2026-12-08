use std::collections::{HashMap, HashSet};
use std::str::FromStr;
use std::time::SystemTime;

use hololive_shared::postgres::{Querier, Row, Statement};
use hololive_shared::sha256::sha256;
use thiserror::Error;

use super::apply::apply_rows;
use super::claim::StartedOperation;
use super::failure::failure_transitions;
use super::{Delivery, Store, StoreError, column, millis, parsed, sorted_unique};
use crate::youtube::DeliveryStatus;
use crate::youtube::lifecycle::Failure;
use hololive_shared::youtube::hex;

const INSERT: Statement = Statement::asset(include_str!("../queries/send_request_insert.sql"));
const GET: Statement = Statement::asset(include_str!("../queries/send_request_get.sql"));
const LOAD: Statement = Statement::asset(include_str!("../queries/send_request_load.sql"));
const LOCK: Statement = Statement::asset(include_str!("../queries/send_request_lock.sql"));
const FENCE: Statement = Statement::asset(include_str!("../queries/send_request_fence.sql"));
const BIND: Statement = Statement::asset(include_str!("../queries/send_request_bind.sql"));
const ADVANCE: Statement = Statement::asset(include_str!("../queries/send_request_advance.sql"));
const FALLBACK_BIND: Statement =
    Statement::asset(include_str!("../queries/send_request_fallback_bind.sql"));
const FALLBACK_FENCE: Statement =
    Statement::asset(include_str!("../queries/send_request_fallback_fence.sql"));
const CLEANUP: Statement = Statement::asset(include_str!("../queries/send_request_cleanup.sql"));
const RELEASE_DEAD: Statement =
    Statement::asset(include_str!("../queries/send_request_release_dead.sql"));

pub const MAX_GENERATION: i32 = 2;
const ADVANCE_REASON: &str = "provider_transport";
const CLIENT_REQUEST_ID_BYTES: std::ops::RangeInclusive<usize> = 8..=160;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Route {
    Text,
    RichText,
}

impl Route {
    pub const fn label(self) -> &'static str {
        match self {
            Self::Text => "text",
            Self::RichText => "richtext",
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Error)]
#[error("unknown send request route")]
pub struct ParseRouteError;

impl FromStr for Route {
    type Err = ParseRouteError;

    fn from_str(label: &str) -> Result<Self, Self::Err> {
        [Self::Text, Self::RichText]
            .into_iter()
            .find(|route| route.label() == label)
            .ok_or(ParseRouteError)
    }
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct FrozenRequest {
    pub base_id: String,
    pub room_id: String,
    pub message: String,
    pub message_hash: String,
    pub route: Route,
    pub dedupe_keys: Vec<String>,
    pub member_ids: Vec<i64>,
    pub generation: i32,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct RequestDraft {
    pub base_id: String,
    pub room_id: String,
    pub message: String,
    pub route: Route,
    pub dedupe_keys: Vec<String>,
}

impl From<RequestDraft> for FrozenRequest {
    fn from(draft: RequestDraft) -> Self {
        Self {
            message_hash: message_hash(&draft.message),
            base_id: draft.base_id,
            room_id: draft.room_id,
            message: draft.message,
            route: draft.route,
            dedupe_keys: draft.dedupe_keys,
            member_ids: Vec::new(),
            generation: 0,
        }
    }
}

pub fn message_hash(message: &str) -> String {
    hex(&sha256(message.as_bytes()))
}

fn valid_client_request_id(id: &str) -> bool {
    CLIENT_REQUEST_ID_BYTES.contains(&id.len())
        && id
            .bytes()
            .all(|byte| byte.is_ascii_alphanumeric() || matches!(byte, b'.' | b'_' | b':' | b'-'))
}

fn reissued(base: &str) -> bool {
    base.rsplit_once(":r").is_some_and(|(_, digits)| {
        !digits.is_empty() && digits.bytes().all(|byte| byte.is_ascii_digit())
    })
}

impl FrozenRequest {
    pub fn client_request_id(&self) -> Result<String, StoreError> {
        if self.generation == 0 {
            return Ok(self.base_id.clone());
        }
        if !(1..=MAX_GENERATION).contains(&self.generation) {
            return Err(StoreError::GenerationExhausted);
        }
        let base = self.base_id.trim();
        if base.is_empty() || reissued(base) {
            return Err(StoreError::Invalid(format!(
                "frozen youtube request: base {base:?} cannot be reissued"
            )));
        }
        let id = format!("{base}:r{}", self.generation);
        if valid_client_request_id(&id) {
            Ok(id)
        } else {
            Err(StoreError::Invalid(format!(
                "frozen youtube request: reissued id {id:?} is not a valid clientRequestId"
            )))
        }
    }

    fn decode(row: &Row) -> Result<Self, StoreError> {
        let request = Self {
            base_id: column(row, 0)?,
            room_id: column(row, 1)?,
            message: column(row, 2)?,
            message_hash: column(row, 3)?,
            route: parsed(row, 4, "send request route")?,
            dedupe_keys: column(row, 5)?,
            member_ids: column(row, 6)?,
            generation: column(row, 7)?,
        };
        if request.message_hash == message_hash(&request.message) {
            Ok(request)
        } else {
            Err(StoreError::MessageHashMismatch(request.base_id))
        }
    }
}

struct LockedMember {
    id: i64,
    room_id: String,
    status: String,
    row_version: i64,
    locked_by: Option<String>,
    send_request_id: String,
}

impl LockedMember {
    fn decode(row: &Row) -> Result<Self, StoreError> {
        Ok(Self {
            id: column(row, 0)?,
            room_id: column(row, 1)?,
            status: column(row, 2)?,
            row_version: column(row, 3)?,
            locked_by: column(row, 4)?,
            send_request_id: column(row, 5)?,
        })
    }

    fn matches(&self, before: &Delivery) -> bool {
        self.status == DeliveryStatus::Pending.label()
            && self.row_version == before.row_version
            && self.locked_by == before.locked_by
            && self.room_id == before.room_id
    }
}

fn invalid(detail: &str) -> StoreError {
    StoreError::Invalid(detail.to_owned())
}

fn bound_request(expected: &[Delivery], states: &[LockedMember]) -> Result<String, StoreError> {
    if expected.len() != states.len() {
        return Err(invalid("freeze request: missing delivery"));
    }
    let by_id: HashMap<i64, &Delivery> = expected.iter().map(|row| (row.id, row)).collect();
    let bound = states
        .first()
        .map_or_else(String::new, |state| state.send_request_id.clone());
    for state in states {
        if !by_id
            .get(&state.id)
            .is_some_and(|before| state.matches(before))
        {
            return Err(invalid("freeze request: stale preparation fence"));
        }
        if state.send_request_id != bound {
            return Err(invalid("freeze request: mixed frozen membership"));
        }
    }
    Ok(bound)
}

pub(super) async fn load_request(
    querier: &impl Querier,
    base_id: &str,
) -> Result<FrozenRequest, StoreError> {
    FrozenRequest::decode(&querier.query_one(&GET, &[&base_id]).await?)
}

async fn insert_request(
    querier: &impl Querier,
    request: &FrozenRequest,
) -> Result<FrozenRequest, StoreError> {
    let hash = message_hash(&request.message);
    let row = querier
        .query_one(
            &INSERT,
            &[
                &request.base_id,
                &request.room_id,
                &request.message,
                &hash,
                &request.dedupe_keys,
                &request.member_ids,
                &request.route.label(),
            ],
        )
        .await?;
    let frozen = FrozenRequest::decode(&row)?;
    let same = frozen.room_id == request.room_id
        && frozen.route == request.route
        && frozen.message_hash == hash
        && frozen.member_ids == request.member_ids
        && frozen.dedupe_keys == request.dedupe_keys;
    if same {
        Ok(frozen)
    } else {
        Err(invalid("insert frozen request: existing request collision"))
    }
}

async fn freeze_in_tx(
    querier: &impl Querier,
    deliveries: &[Delivery],
    mut request: FrozenRequest,
) -> Result<FrozenRequest, StoreError> {
    let ids = sorted_unique(deliveries.iter().map(|row| row.id));
    if ids.is_empty() {
        return Err(invalid("freeze request: empty membership"));
    }
    let states = querier
        .query(&LOCK, &[&ids])
        .await?
        .iter()
        .map(LockedMember::decode)
        .collect::<Result<Vec<_>, _>>()?;
    let bound = bound_request(deliveries, &states)?;
    if !bound.is_empty() {
        let frozen = load_request(querier, &bound).await?;
        if sorted_unique(frozen.member_ids.iter().copied()) != ids {
            return Err(invalid("freeze request: incomplete frozen membership"));
        }
        return Ok(frozen);
    }
    request.member_ids.clone_from(&ids);
    let frozen = insert_request(querier, &request).await?;
    let bound = querier.execute(&BIND, &[&ids, &request.base_id]).await?;
    if usize::try_from(bound).ok() != Some(ids.len()) {
        return Err(invalid("freeze request: bind fence changed"));
    }
    Ok(frozen)
}

async fn verify_owners(
    querier: &impl Querier,
    operation: &StartedOperation,
    base_id: &str,
) -> Result<(), StoreError> {
    for group in operation.groups() {
        let owner = &group.owner;
        let valid: Option<bool> = querier
            .query_one(
                &FENCE,
                &[&owner.id, &owner.row_version, &base_id, &owner.locked_by],
            )
            .await?
            .try_get(0)
            .map_err(|error| StoreError::Db(hololive_shared::postgres::Error::Db(error)))?;
        if valid != Some(true) {
            return Err(invalid("advance request generation: stale owner"));
        }
    }
    Ok(())
}

async fn freeze_fallback(
    querier: &impl Querier,
    operation: &StartedOperation,
    by_owner: &HashMap<i64, FrozenRequest>,
    owner: &Delivery,
) -> Result<FrozenRequest, StoreError> {
    let request = by_owner
        .get(&owner.id)
        .filter(|request| request.room_id == owner.room_id)
        .ok_or_else(|| invalid("freeze fallback requests: owner mismatch"))?;
    let bound: String = column(
        &querier
            .query_one(
                &FALLBACK_FENCE,
                &[&owner.id, &owner.row_version, &owner.locked_by],
            )
            .await?,
        0,
    )?;
    if bound.is_empty() || bound == request.base_id {
        return Err(invalid(
            "freeze fallback requests: invalid original request",
        ));
    }
    let original = load_request(querier, &bound).await?;
    let owners: HashSet<i64> = operation.owner_ids().into_iter().collect();
    if original.member_ids.len() != owners.len() {
        return Err(invalid(
            "freeze fallback requests: original membership mismatch",
        ));
    }
    if !owners.iter().all(|id| original.member_ids.contains(id)) {
        return Err(invalid("freeze fallback requests: original member absent"));
    }
    let saved = insert_request(querier, request).await?;
    querier
        .execute(&FALLBACK_BIND, &[&owner.id, &request.base_id])
        .await?;
    Ok(saved)
}

impl Store {
    pub async fn load_frozen_requests(
        &self,
        delivery_ids: &[i64],
    ) -> Result<Vec<FrozenRequest>, StoreError> {
        self.lease()
            .await?
            .query(&LOAD, &[&delivery_ids])
            .await?
            .iter()
            .map(FrozenRequest::decode)
            .collect()
    }

    pub async fn freeze_request(
        &self,
        deliveries: &[Delivery],
        draft: RequestDraft,
    ) -> Result<FrozenRequest, StoreError> {
        let mut lease = self.lease().await?;
        let tx = lease.transaction().await?;
        let frozen = freeze_in_tx(&tx, deliveries, draft.into()).await?;
        tx.commit().await.map_err(StoreError::Commit)?;
        Ok(frozen)
    }

    pub async fn advance_request_generation(
        &self,
        operation: &StartedOperation,
        mut request: FrozenRequest,
    ) -> Result<FrozenRequest, StoreError> {
        if operation.groups().is_empty() {
            return Err(invalid("advance request generation: invalid operation"));
        }
        if request.generation >= MAX_GENERATION {
            return Err(StoreError::GenerationExhausted);
        }
        let failure = Failure::Retryable {
            retry_after: std::time::Duration::ZERO,
        };
        let plan = failure_transitions(self.retry, operation, failure, ADVANCE_REASON)?;
        if plan
            .transitions
            .iter()
            .any(|transition| transition.after.status == DeliveryStatus::Failed)
        {
            return Err(invalid(
                "advance request generation: retry budget exhausted",
            ));
        }
        let mut lease = self.settlement_lease().await?;
        let tx = lease.transaction().await?;
        verify_owners(&tx, operation, &request.base_id).await?;
        let advanced = tx
            .execute(&ADVANCE, &[&request.base_id, &request.generation])
            .await?;
        if advanced != 1 {
            return Err(invalid(
                "advance request generation: generation fence changed",
            ));
        }
        apply_rows(&tx, "advance request generation", &plan.transitions, None).await?;
        tx.commit().await.map_err(StoreError::Commit)?;
        request.generation += 1;
        Ok(request)
    }

    pub async fn freeze_fallback_requests(
        &self,
        operation: &StartedOperation,
        requests: Vec<FrozenRequest>,
    ) -> Result<Vec<FrozenRequest>, StoreError> {
        if operation.groups().is_empty() || requests.len() != operation.groups().len() {
            return Err(invalid("freeze fallback requests: incomplete operation"));
        }
        let mut by_owner = HashMap::new();
        for request in requests {
            let [owner] = request.member_ids[..] else {
                return Err(invalid("freeze fallback requests: singleton required"));
            };
            by_owner.insert(owner, request);
        }
        let mut lease = self.lease().await?;
        let tx = lease.transaction().await?;
        let mut frozen = Vec::with_capacity(by_owner.len());
        for group in operation.groups() {
            frozen.push(freeze_fallback(&tx, operation, &by_owner, &group.owner).await?);
        }
        tx.commit().await.map_err(StoreError::Commit)?;
        Ok(frozen)
    }

    pub async fn release_unsendable_requests(&self, limit: usize) -> Result<usize, StoreError> {
        if limit == 0 {
            return Err(invalid("release unsendable requests: invalid limit"));
        }
        let limit = i64::try_from(limit).unwrap_or(i64::MAX);
        let released = self
            .lease()
            .await?
            .query(
                &RELEASE_DEAD,
                &[
                    &millis(self.config.claim_freshness),
                    &millis(self.config.lock_timeout),
                    &limit,
                ],
            )
            .await?;
        Ok(released.len())
    }

    pub async fn cleanup_orphan_requests(
        &self,
        cutoff: SystemTime,
        limit: usize,
    ) -> Result<u64, StoreError> {
        if limit == 0 {
            return Err(invalid("cleanup orphan requests: invalid limit"));
        }
        let limit = i64::try_from(limit).unwrap_or(i64::MAX);
        Ok(self
            .lease()
            .await?
            .execute(&CLEANUP, &[&cutoff, &limit])
            .await?)
    }
}
