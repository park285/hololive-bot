use std::collections::{HashMap, HashSet};
use std::sync::LazyLock;

use hololive_shared::contracts::youtube::OutboxKind;
use hololive_shared::postgres::{Querier, Row, Statement};

use super::ledger::{LedgerRecord, load_ledger};
use super::{Delivery, Member, Outbox, Store, StoreError};
use crate::youtube::DeliveryStatus;
use crate::youtube::fence::{self, Observation};
use crate::youtube::resolver::{DeliverySnapshot, Resolution};
use hololive_shared::youtube::contentid::LogicalKey;

static GROUP_PARENTS: LazyLock<Statement> = LazyLock::new(|| {
    super::compose(
        include_str!("../queries/handoff_group_parents.sql"),
        "/* fragment:transition_group_candidates */",
        include_str!("../queries/transition_group_candidates.sql"),
    )
});

static GROUP_ROWS: LazyLock<Statement> = LazyLock::new(|| {
    super::compose(
        include_str!("../queries/transition_group_rows.sql"),
        "/* fragment:transition_group_candidates */",
        include_str!("../queries/transition_group_candidates.sql"),
    )
});

#[derive(Clone, Debug)]
pub(super) struct Requested {
    pub key: LogicalKey,
    pub id: i64,
    pub candidates: Vec<String>,
}

impl Requested {
    pub fn new(delivery: &Delivery, outbox: &Outbox) -> Result<Self, StoreError> {
        Self::build(delivery, outbox.kind, &outbox.content_id, &outbox.payload)
    }

    pub fn for_member(member: &Member) -> Result<Self, StoreError> {
        Self::build(
            &member.delivery,
            member.kind,
            &member.content_id,
            &member.payload,
        )
    }

    fn build(
        delivery: &Delivery,
        kind: OutboxKind,
        content_id: &str,
        payload: &str,
    ) -> Result<Self, StoreError> {
        let key = LogicalKey::for_delivery(kind, content_id, payload, &delivery.room_id)?;
        let mut candidates = vec![content_id.trim().to_owned(), key.logical_id.clone()];
        for prefix in ["short:", "community:"] {
            if let Some(raw) = key.logical_id.strip_prefix(prefix) {
                candidates.push(raw.to_owned());
            }
        }
        let mut seen = HashSet::new();
        candidates.retain(|candidate| seen.insert(candidate.clone()));
        Ok(Self {
            key,
            id: delivery.id,
            candidates,
        })
    }
}

pub(super) fn requested_for(
    deliveries: &[Delivery],
    outboxes: &HashMap<i64, Outbox>,
) -> Result<Vec<Requested>, StoreError> {
    deliveries
        .iter()
        .map(|delivery| {
            let outbox = outboxes.get(&delivery.outbox_id).ok_or_else(|| {
                StoreError::Invalid(format!(
                    "delivery {} outbox {} is absent",
                    delivery.id, delivery.outbox_id
                ))
            })?;
            Requested::new(delivery, outbox)
        })
        .collect()
}

#[derive(Clone, Copy, Debug)]
pub(super) struct ClaimFence<'a> {
    pub action: &'static str,
    pub claimed: &'a [Delivery],
}

pub(super) const UNSCOPED: Scope<'static> = Scope {
    current: None,
    fence: None,
};

pub(super) struct Scope<'a> {
    pub current: Option<&'a HashSet<i64>>,
    pub fence: Option<ClaimFence<'a>>,
}

struct Members {
    rows: HashMap<i64, Member>,
    snapshots: Vec<DeliverySnapshot>,
}

#[derive(Debug, Default)]
pub(super) struct Resolved {
    pub resolutions: Vec<Resolution>,
    pub rows: HashMap<i64, Member>,
    pub ledger: HashMap<LogicalKey, LedgerRecord>,
}

impl Resolved {
    pub fn member(&self, snapshot: &DeliverySnapshot) -> Result<&Member, StoreError> {
        self.rows.get(&snapshot.id).ok_or_else(|| {
            StoreError::Invalid(format!("delivery {} snapshot row is absent", snapshot.id))
        })
    }

    pub fn row(&self, snapshot: &DeliverySnapshot) -> Result<Delivery, StoreError> {
        self.rows
            .get(&snapshot.id)
            .map(|member| member.delivery.clone())
            .ok_or_else(|| {
                StoreError::Invalid(format!("delivery {} snapshot row is absent", snapshot.id))
            })
    }
}

pub(super) fn snapshot(member: &Member, current: bool) -> DeliverySnapshot {
    let delivery = &member.delivery;
    DeliverySnapshot {
        id: delivery.id,
        outbox_id: delivery.outbox_id,
        kind: member.kind,
        content_id: member.content_id.clone(),
        payload: member.payload.clone(),
        room_id: delivery.room_id.clone(),
        status: delivery.status,
        attempt_count: delivery.attempt_count,
        next_attempt_at: delivery.next_attempt_at,
        created_at: delivery.created_at,
        locked_at: delivery.locked_at,
        row_version: delivery.row_version,
        in_current_batch: current,
    }
}

pub(super) fn member_key(member: &Member) -> Result<LogicalKey, StoreError> {
    Ok(LogicalKey::for_delivery(
        member.kind,
        &member.content_id,
        &member.payload,
        &member.delivery.room_id,
    )?)
}

fn unique_keys(requested: &[Requested]) -> Vec<LogicalKey> {
    let mut seen = HashSet::new();
    requested
        .iter()
        .filter(|request| seen.insert(request.key.clone()))
        .map(|request| request.key.clone())
        .collect()
}

pub(super) fn claim_fence(
    action: &'static str,
    claimed: &[Delivery],
    rows: &[Member],
) -> Result<(), StoreError> {
    let loaded: HashMap<i64, &Delivery> = rows
        .iter()
        .map(|member| (member.delivery.id, &member.delivery))
        .collect();
    let mut seen = HashSet::new();
    let mut want = Vec::new();
    let mut observed = Vec::new();
    for claim in claimed.iter().filter(|claim| seen.insert(claim.id)) {
        want.push(claim.id);
        if let Some(row) = loaded.get(&claim.id) {
            observed.push(Observation {
                id: row.id,
                status: row.status.label().to_owned(),
                status_matches: row.status == DeliveryStatus::Pending,
                owner_matches: row.locked_by == claim.locked_by,
                version_matches: row.row_version == claim.row_version,
                lease_valid: true,
                membership_matches: true,
                members_non_terminal: true,
                request_matches: true,
                applied: true,
            });
        }
    }
    let held = observed.len() == want.len()
        && observed
            .iter()
            .all(|row| row.status_matches && row.owner_matches && row.version_matches);
    if !held {
        for row in &mut observed {
            row.applied = false;
        }
        fence::check(action, &want, &observed)?;
    }
    if let Some(row) = want
        .iter()
        .filter_map(|id| loaded.get(id))
        .find(|row| row.locked_at.is_none() || row.row_version <= 0)
    {
        return Err(StoreError::Conflict {
            action,
            detail: format!("delivery {} was not claimed", row.id),
        });
    }
    Ok(())
}

impl Store {
    pub(super) const fn window(&self, requested: usize) -> usize {
        requested * (self.config.logical_group_limit + 2)
    }

    async fn group_query(
        &self,
        querier: &impl Querier,
        statement: &Statement,
        requested: &[Requested],
    ) -> Result<Vec<Row>, StoreError> {
        let ids: Vec<i64> = requested.iter().map(|request| request.id).collect();
        let (mut rooms, mut kinds, mut candidates) = (Vec::new(), Vec::new(), Vec::new());
        for request in requested {
            for candidate in &request.candidates {
                rooms.push(request.key.room_id.as_str());
                kinds.push(request.key.kind.label());
                candidates.push(candidate.as_str());
            }
        }
        let limit = i64::try_from(self.window(requested.len())).unwrap_or(i64::MAX);
        Ok(querier
            .query(statement, &[&ids, &rooms, &kinds, &candidates, &limit])
            .await?)
    }

    pub(super) async fn group_rows(
        &self,
        querier: &impl Querier,
        requested: &[Requested],
    ) -> Result<Vec<Member>, StoreError> {
        let rows = self.group_query(querier, &GROUP_ROWS, requested).await?;
        rows.iter().map(Member::decode).collect()
    }

    pub(super) async fn group_parents(
        &self,
        querier: &impl Querier,
        requested: &[Requested],
    ) -> Result<Vec<i64>, StoreError> {
        let rows = self.group_query(querier, &GROUP_PARENTS, requested).await?;
        rows.iter().map(|row| super::column(row, 0)).collect()
    }

    pub(super) async fn resolve_groups(
        &self,
        querier: &impl Querier,
        requested: &[Requested],
        scope: &Scope<'_>,
    ) -> Result<Resolved, StoreError> {
        if requested.is_empty() {
            return Ok(Resolved::default());
        }
        let rows = self.group_rows(querier, requested).await?;
        if rows.len() >= self.window(requested.len()) {
            return Err(StoreError::Invalid(
                "resolve logical groups: logical group window is incomplete".to_owned(),
            ));
        }
        let keys = unique_keys(requested);
        let members = self.snapshots(rows, scope.current, &keys)?;
        if let Some(fence) = scope.fence {
            let loaded: Vec<Member> = members.rows.values().cloned().collect();
            claim_fence(fence.action, fence.claimed, &loaded)?;
        }
        let ledger = load_ledger(querier, &keys).await?;
        let evidence: Vec<_> = ledger.values().map(LedgerRecord::evidence).collect();
        Ok(Resolved {
            resolutions: self.resolver.resolve(&members.snapshots, &evidence, &keys),
            rows: members.rows,
            ledger,
        })
    }

    fn snapshots(
        &self,
        rows: Vec<Member>,
        current: Option<&HashSet<i64>>,
        keys: &[LogicalKey],
    ) -> Result<Members, StoreError> {
        let wanted: HashSet<&LogicalKey> = keys.iter().collect();
        let mut counts: HashMap<LogicalKey, usize> = HashMap::new();
        let mut members = HashMap::new();
        let mut snapshots = Vec::new();
        for member in rows {
            let is_current = current.is_some_and(|ids| ids.contains(&member.delivery.id));
            let key = match member_key(&member) {
                Ok(key) => key,
                Err(error) if is_current => return Err(error),
                Err(_) => continue,
            };
            if !wanted.contains(&key) {
                continue;
            }
            let count = counts.entry(key.clone()).or_default();
            *count += 1;
            if *count > self.config.logical_group_limit {
                return Err(StoreError::Invalid(format!(
                    "logical group {} exceeds limit {}",
                    key.hash(),
                    self.config.logical_group_limit
                )));
            }
            snapshots.push(snapshot(&member, is_current));
            members.insert(member.delivery.id, member);
        }
        Ok(Members {
            rows: members,
            snapshots,
        })
    }
}
