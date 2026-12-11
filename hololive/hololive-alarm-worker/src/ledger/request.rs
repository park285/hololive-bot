use std::str::FromStr;
use std::time::Duration;

use hololive_shared::postgres::{Json, Querier, Row, Statement, ToSql};

use super::fence::{self, Action, Checks, Observation, Step};
use super::transition::RouteRow;
use super::{
    Claim, Error, Invalid, MAX_GENERATION, Reissue, Status, Worker, column, millis, sha256_hex,
    unique_ids,
};

const LOCK: Statement = Statement::asset(include_str!("queries/send_request_lock.sql"));
const MEMBERS: Statement = Statement::asset(include_str!("queries/send_request_members.sql"));
const PIN: Statement = Statement::asset(include_str!("queries/send_request_pin.sql"));
const BEGIN: Statement = Statement::asset(include_str!("queries/send_request_begin.sql"));
const REISSUE: Statement = Statement::asset(include_str!("queries/send_request_reissue.sql"));
const MARK_SENT: Statement = Statement::asset(include_str!("queries/mark_sent.sql"));

const REISSUE_SUFFIX: &str = ":r";
const REQUEST_ID_BYTES: std::ops::RangeInclusive<usize> = 8..=160;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Route {
    Text,
    RichText,
    KakaoCard,
}

impl Route {
    pub const fn label(self) -> &'static str {
        match self {
            Self::Text => "text",
            Self::RichText => "richtext",
            Self::KakaoCard => "kakaocard",
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, thiserror::Error)]
#[error("unknown send request route")]
pub struct ParseRouteError;

impl FromStr for Route {
    type Err = ParseRouteError;

    fn from_str(label: &str) -> Result<Self, Self::Err> {
        [Self::Text, Self::RichText, Self::KakaoCard]
            .into_iter()
            .find(|route| route.label() == label)
            .ok_or(ParseRouteError)
    }
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Unit {
    pub id: i64,
    pub client_request_id: String,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct SendRequest {
    pub body: String,
    pub route: Route,
    pub body_hash: String,
    pub room_id: String,
    pub delivery_ids: Vec<i64>,
    pub base_client_request_id: String,
    pub client_request_id: String,
    pub generation: i32,
}

struct Locked {
    body: String,
    route: String,
    body_hash: String,
    delivery_ids: Option<Vec<i64>>,
    base_client_request_id: String,
    client_request_id: String,
    generation: i32,
    room_id: String,
}

impl Locked {
    fn read(row: &Row) -> Result<Self, Error> {
        Ok(Self {
            body: column(row, 0)?,
            route: column(row, 1)?,
            body_hash: column(row, 2)?,
            delivery_ids: column(row, 3)?,
            base_client_request_id: column(row, 4)?,
            client_request_id: column(row, 5)?,
            generation: column(row, 6)?,
            room_id: column(row, 7)?,
        })
    }

    fn pinned(self) -> Result<Option<SendRequest>, Error> {
        if self.body_hash.is_empty() {
            return Ok(None);
        }
        let route = self.route.parse().map_err(|_| {
            Error::Inconsistent(format!("unknown send request route {:?}", self.route))
        })?;
        Ok(Some(SendRequest {
            body: self.body,
            route,
            body_hash: self.body_hash,
            room_id: self.room_id,
            delivery_ids: self.delivery_ids.unwrap_or_default(),
            base_client_request_id: self.base_client_request_id,
            client_request_id: self.client_request_id,
            generation: self.generation,
        }))
    }
}

fn valid_request_id(id: &str) -> bool {
    REQUEST_ID_BYTES.contains(&id.len())
        && id
            .bytes()
            .all(|byte| byte.is_ascii_alphanumeric() || matches!(byte, b'.' | b'_' | b':' | b'-'))
}

pub fn reissued_client_request_id(base: &str, generation: i32) -> Option<String> {
    let base = base.trim();
    let reissued = base.rsplit_once(REISSUE_SUFFIX).is_some_and(|(_, digits)| {
        !digits.is_empty() && digits.bytes().all(|b| b.is_ascii_digit())
    });
    if base.is_empty() || !(1..=MAX_GENERATION).contains(&generation) || reissued {
        return None;
    }
    let candidate = format!("{base}{REISSUE_SUFFIX}{generation}");
    valid_request_id(&candidate).then_some(candidate)
}

fn pin_miss(claims: &[Claim]) -> Error {
    let observed: Vec<Observation> = claims
        .iter()
        .map(|claim| Observation {
            id: claim.id,
            status: Status::Leased,
            checks: Checks {
                status: true,
                owner: true,
                version: true,
                lease: true,
                membership: true,
                members_live: true,
                request: false,
            },
            applied: false,
        })
        .collect();
    let ids: Vec<i64> = claims.iter().map(|claim| claim.id).collect();
    fence::check(Action::PinSendRequest, &ids, &observed).map_or_else(Error::Fence, |()| {
        Error::Inconsistent("pin send request: no pinned row".to_owned())
    })
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Draft {
    pub body: String,
    pub route: Route,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Admitted {
    pub iris_request_id: String,
    pub first_check: Duration,
}

fn pinned_request(locked: Locked, draft: &Draft, mut delivery_ids: Vec<i64>) -> SendRequest {
    delivery_ids.sort_unstable();
    SendRequest {
        body: draft.body.clone(),
        route: draft.route,
        body_hash: sha256_hex(draft.body.as_bytes()),
        room_id: locked.room_id,
        delivery_ids,
        base_client_request_id: locked.client_request_id.clone(),
        client_request_id: locked.client_request_id,
        generation: locked.generation,
    }
}

async fn pin(querier: &impl Querier, unit: &Unit, request: &SendRequest) -> Result<bool, Error> {
    let pinned = querier
        .query(
            &PIN,
            &[
                &unit.id,
                &request.body,
                &request.route.label(),
                &request.body_hash,
                &request.delivery_ids,
                &request.base_client_request_id,
            ],
        )
        .await?;
    Ok(pinned.len() == 1)
}

impl Worker {
    pub async fn load_request(
        &self,
        unit: &Unit,
        claims: &[Claim],
    ) -> Result<Option<SendRequest>, Error> {
        self.prepare_request(unit, claims, None).await
    }

    pub async fn pin_request(
        &self,
        unit: &Unit,
        claims: &[Claim],
        draft: &Draft,
    ) -> Result<SendRequest, Error> {
        self.prepare_request(unit, claims, Some(draft))
            .await?
            .ok_or_else(|| {
                Error::Inconsistent("pin send request: request stayed unpinned".to_owned())
            })
    }

    async fn prepare_request(
        &self,
        unit: &Unit,
        claims: &[Claim],
        draft: Option<&Draft>,
    ) -> Result<Option<SendRequest>, Error> {
        if claims.is_empty() {
            return Err(Invalid::NoDeliveries.into());
        }
        let step = Step {
            action: if draft.is_some() {
                Action::PinSendRequest
            } else {
                Action::LoadSendRequest
            },
            statement: &MEMBERS,
        };
        let ids = unique_ids(claims.iter().map(|claim| claim.id))?;
        let mut lease = self.lease().await?;
        let tx = lease.transaction().await?;
        let locked = Locked::read(&tx.query_one(&LOCK, &[&unit.id]).await?)?;
        let params: [&(dyn ToSql + Sync); 4] =
            [&unit.id, &Json(claims), &self.id(), &unit.client_request_id];
        fence::apply(&tx, step, &ids, &params).await?;
        let (Some(draft), true) = (draft, locked.body_hash.is_empty()) else {
            let pinned = locked.pinned()?;
            tx.rollback().await?;
            return Ok(pinned);
        };
        let request = pinned_request(locked, draft, ids);
        if !pin(&tx, unit, &request).await? {
            return Err(pin_miss(claims));
        }
        tx.commit().await?;
        Ok(Some(request))
    }

    pub async fn begin_request(
        &self,
        unit: &Unit,
        claims: &[Claim],
        lease: Duration,
    ) -> Result<(), Error> {
        let lease_ms = millis(lease)?;
        if claims.is_empty() {
            return Err(Invalid::NoDeliveries.into());
        }
        let step = Step {
            action: Action::BeginSendRequest,
            statement: &BEGIN,
        };
        let ids = unique_ids(claims.iter().map(|claim| claim.id))?;
        let db = self.settlement_lease().await?;
        fence::apply(
            &db,
            step,
            &ids,
            &[
                &unit.id,
                &Json(claims),
                &self.id(),
                &unit.client_request_id,
                &lease_ms,
            ],
        )
        .await
    }

    pub async fn mark_sent(
        &self,
        unit_id: i64,
        claims: &[Claim],
        admitted: &Admitted,
    ) -> Result<(), Error> {
        if claims.is_empty() {
            return Ok(());
        }
        if admitted.iris_request_id.is_empty() {
            return Err(Invalid::IrisRequestId.into());
        }
        let ids = unique_ids(claims.iter().map(|claim| claim.id))?;
        let first_check = millis(admitted.first_check)?;
        let step = Step {
            action: Action::MarkSent,
            statement: &MARK_SENT,
        };
        let db = self.settlement_lease().await?;
        fence::apply(
            &db,
            step,
            &ids,
            &[
                &Json(claims),
                &self.id(),
                &unit_id,
                &admitted.iris_request_id,
                &first_check,
            ],
        )
        .await
    }

    pub async fn reissue_request(
        &self,
        unit_id: i64,
        request: &SendRequest,
        reissues: &[Reissue],
    ) -> Result<(), Error> {
        if request.generation >= MAX_GENERATION {
            return Err(Error::GenerationExhausted);
        }
        if reissues.is_empty() {
            return Err(Invalid::NoDeliveries.into());
        }
        let ids = unique_ids(reissues.iter().map(|reissue| reissue.id))?;
        let next_id =
            reissued_client_request_id(&request.base_client_request_id, request.generation + 1)
                .ok_or(Invalid::ReissueRequestId)?;
        let rows: Vec<RouteRow<'_>> = reissues.iter().map(RouteRow::reissue).collect();
        let step = Step {
            action: Action::ReissueSendRequest,
            statement: &REISSUE,
        };
        let db = self.settlement_lease().await?;
        fence::apply(
            &db,
            step,
            &ids,
            &[
                &unit_id,
                &Json(&rows),
                &self.id(),
                &request.client_request_id,
                &request.generation,
                &next_id,
            ],
        )
        .await
    }
}
