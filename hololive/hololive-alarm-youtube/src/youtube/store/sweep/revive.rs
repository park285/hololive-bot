use std::collections::HashSet;
use std::time::{Duration, SystemTime};

use hololive_shared::kakaobot;
use hololive_shared::postgres::{Querier, Statement};
use hololive_shared::youtube::contentid::LogicalKey;

use super::super::apply::{Attempted, Plan, Transition, apply_rows};
use super::super::claim::blocked;
use super::super::failure::{mutated, row_snapshot};
use super::super::groups::{Resolved, member_key};
use super::super::{
    ApplyError, ApplyOutcome, ApplyResult, Blocked, Member, Store, StoreError, millis,
};
use super::{
    Checked, EXPIRED_REASON, GENERATIONS_EXHAUSTED_REASON, active_lock, checked, limit_param,
};
use crate::youtube::DeliveryStatus;
use crate::youtube::lifecycle::{
    KAKAO_TERMINAL_REASONS, ReviveInput, RevivePolicy, Rule, evaluate_revive,
};
use crate::youtube::resolver::{Outcome, Owned, Resolution};

const REVIVE_CANDIDATES: Statement = Statement::asset(include_str!(
    "../../queries/transition_revive_candidates.sql"
));
const TERMINAL_REASONS: [&str; 2] = [EXPIRED_REASON, GENERATIONS_EXHAUSTED_REASON];
const ROOM_NOT_JOINED_PREFIX: &str = "handoff_room_not_joined:";
const REVIVE_PLAN: Plan = Plan {
    action: "revive failed logical groups",
    mixed: "logical groups contain mixed FAILED pre-state and PENDING post-state",
};

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ReviveReport {
    pub result: ApplyResult,
    pub revived_groups: usize,
    pub revived_deliveries: usize,
    pub blocked: Vec<Blocked>,
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub(in crate::youtube) struct ReviveCursor(Option<(SystemTime, i64)>);

#[derive(Clone, Copy)]
struct ReviveBatch {
    policy: RevivePolicy,
    limit: usize,
    after: ReviveCursor,
}

impl ReviveBatch {
    fn next_cursor(self, rows: &[Member]) -> ReviveCursor {
        let tail = rows.last().filter(|_| rows.len() == self.limit);
        ReviveCursor(tail.map(|row| (row.delivery.created_at, row.delivery.id)))
    }
}

type Revived = (Vec<Transition>, Rule);
type RevivePage = (ReviveReport, ReviveCursor);

#[derive(Default)]
struct Reviving {
    next: ReviveCursor,
    transitions: Vec<Transition>,
    rules: Vec<Rule>,
    blocked: Vec<Blocked>,
    groups: usize,
}

struct ReviveScan<'a> {
    policy: RevivePolicy,
    at: SystemTime,
    keys: &'a HashSet<LogicalKey>,
    resolved: &'a Resolved,
    lock_timeout: Duration,
}

impl ReviveScan<'_> {
    fn input(&self, owned: &Owned, rows: &[&Member]) -> Result<ReviveInput, StoreError> {
        let lead = self.resolved.member(&owned.owner)?;
        Ok(ReviveInput {
            owner: row_snapshot(&lead.delivery),
            followers: owned
                .followers
                .iter()
                .map(|row| {
                    self.resolved
                        .member(row)
                        .map(|member| row_snapshot(&member.delivery))
                })
                .collect::<Result<_, _>>()?,
            ledger_present: false,
            outbox_never_sent: rows.iter().all(|row| row.outbox_sent_at.is_none()),
            source_observed_at: lead.outbox_created_at,
            active_lock: rows
                .iter()
                .any(|row| active_lock(row, self.at, self.lock_timeout)),
        })
    }

    fn evaluate(&self, owned: &Owned) -> Result<Option<Revived>, StoreError> {
        let members = owned.members();
        let rows = members
            .iter()
            .map(|member| self.resolved.member(member))
            .collect::<Result<Vec<_>, _>>()?;
        if rows.iter().any(|row| {
            let reason = row.delivery.error.as_str();
            TERMINAL_REASONS.contains(&reason)
                || reason.starts_with(ROOM_NOT_JOINED_PREFIX)
                || (kakaobot::is_room(&row.delivery.room_id)
                    && KAKAO_TERMINAL_REASONS.contains(&reason))
        }) {
            return Ok(None);
        }
        let input = self.input(owned, &rows)?;
        let Ok(decision) = evaluate_revive(self.policy, &input, self.at) else {
            return Ok(None);
        };
        let transitions = decision
            .mutations
            .iter()
            .map(|mutation| {
                let before = rows
                    .iter()
                    .find(|row| row.delivery.id == mutation.id)
                    .ok_or_else(|| StoreError::Atomicity {
                        action: REVIVE_PLAN.action,
                        detail: "revive mutation escaped logical group".to_owned(),
                    })?;
                Ok(mutated(before.delivery.clone(), mutation, ""))
            })
            .collect::<Result<Vec<_>, StoreError>>()?;
        Ok(Some((transitions, decision.rule)))
    }
}

impl Reviving {
    fn resolution(
        &mut self,
        scan: &ReviveScan<'_>,
        resolution: &Resolution,
    ) -> Result<(), StoreError> {
        if !resolution.key().is_some_and(|key| scan.keys.contains(key)) {
            return Ok(());
        }
        let (key, owned) = match resolution {
            Resolution::Breach(_) => {
                self.blocked.extend(blocked(resolution));
                return Ok(());
            }
            Resolution::Group {
                key,
                outcome: Outcome::Failed(owned),
            } => (key, owned),
            Resolution::Group { .. } => return Ok(()),
        };
        if scan.resolved.ledger.contains_key(key) {
            return Ok(());
        }
        if let Some((transitions, rule)) = scan.evaluate(owned)? {
            self.transitions.extend(transitions);
            self.rules.push(rule);
            self.groups += 1;
        }
        Ok(())
    }
}

impl Store {
    async fn revive_candidates(
        &self,
        tx: &impl Querier,
        batch: ReviveBatch,
    ) -> Result<Option<Checked>, StoreError> {
        let (created_at, id) = batch.after.0.unzip();
        let rows = tx
            .query(
                &REVIVE_CANDIDATES,
                &[
                    &DeliveryStatus::Failed.label(),
                    &millis(self.config.lock_timeout),
                    &millis(batch.policy.freshness()),
                    &limit_param(batch.limit),
                    &TERMINAL_REASONS.as_slice(),
                    &ROOM_NOT_JOINED_PREFIX,
                    &kakaobot::ROOM_PREFIX,
                    &KAKAO_TERMINAL_REASONS.as_slice(),
                    &created_at,
                    &id,
                ],
            )
            .await?;
        checked(&rows)
    }

    async fn next_revive_page(
        &self,
        tx: &impl Querier,
        mut batch: ReviveBatch,
    ) -> Result<Option<Checked>, StoreError> {
        let page = self.revive_candidates(tx, batch).await?;
        if page.is_none() && batch.after.0.is_some() {
            batch.after = ReviveCursor::default();
            return self.revive_candidates(tx, batch).await;
        }
        Ok(page)
    }

    async fn revive_tx(
        &self,
        batch: ReviveBatch,
        reviving: &mut Reviving,
    ) -> Result<Vec<i64>, StoreError> {
        let mut lease = self.lease().await?;
        let tx = lease.transaction().await?;
        let Some(candidates) = self.next_revive_page(&tx, batch).await? else {
            tx.commit().await.map_err(StoreError::Commit)?;
            return Ok(Vec::new());
        };
        reviving.next = batch.next_cursor(&candidates.rows);
        let keys = candidates
            .rows
            .iter()
            .map(member_key)
            .collect::<Result<HashSet<_>, _>>()?;
        let resolved = self.resolve_members(&tx, &candidates.rows).await?;
        let scan = ReviveScan {
            policy: batch.policy,
            at: candidates.at,
            keys: &keys,
            resolved: &resolved,
            lock_timeout: self.config.lock_timeout,
        };
        for resolution in &resolved.resolutions {
            reviving.resolution(&scan, resolution)?;
        }
        reviving
            .transitions
            .sort_by_key(|transition| transition.before.id);
        let applied = apply_rows(&tx, REVIVE_PLAN.action, &reviving.transitions, None).await?;
        tx.commit().await.map_err(StoreError::Commit)?;
        Ok(applied.outbox_ids)
    }

    async fn revive_attempt(&self, batch: ReviveBatch) -> Attempted<RevivePage> {
        let mut reviving = Reviving::default();
        let outcome = self.revive_tx(batch, &mut reviving).await;
        let report = ReviveReport {
            result: ApplyResult::applied([]),
            revived_groups: reviving.groups,
            revived_deliveries: reviving.transitions.len(),
            blocked: reviving.blocked,
        };
        Attempted {
            value: Some((report, reviving.next)),
            transitions: reviving.transitions,
            rules: reviving.rules,
            outcome,
        }
    }

    pub async fn revive_failed(
        &self,
        freshness: Duration,
        limit: usize,
    ) -> Result<ReviveReport, ApplyError> {
        self.revive_failed_page(freshness, limit, &mut ReviveCursor::default())
            .await
    }

    pub(in crate::youtube) async fn revive_failed_page(
        &self,
        freshness: Duration,
        limit: usize,
        cursor: &mut ReviveCursor,
    ) -> Result<ReviveReport, ApplyError> {
        let conflict = |detail: &str| {
            ApplyError::of(
                ApplyOutcome::Conflict,
                StoreError::Invalid(format!("revive failed logical groups: {detail}")),
            )
        };
        let policy = RevivePolicy::new(true, freshness, self.config.logical_group_limit)
            .map_err(|error| conflict(&error.to_string()))?;
        if limit == 0 {
            return Err(conflict("limit must be positive"));
        }
        let batch = ReviveBatch {
            policy,
            limit,
            after: *cursor,
        };
        let driven = self
            .drive(&REVIVE_PLAN, || self.revive_attempt(batch))
            .await?;
        let (mut report, next) = driven.value.unwrap_or_else(|| {
            (
                ReviveReport {
                    result: ApplyResult::applied([]),
                    revived_groups: 0,
                    revived_deliveries: 0,
                    blocked: Vec::new(),
                },
                ReviveCursor::default(),
            )
        });
        if driven.result.outcome == ApplyOutcome::Applied {
            *cursor = next;
        }
        report.result = driven.result;
        Ok(report)
    }
}
