use std::time::{Duration, SystemTime};

use hololive_db::postgres::{Querier, Statement};
use hololive_shared::kakaobot;

use super::super::apply::{
    ApplyError, ApplyOutcome, ApplyResult, Attempted, Plan, Transition, apply_rows,
};
use super::super::failure::decided;
use super::super::resolved::{Resolved, resolve};
use super::super::{
    connection::Store, error::StoreError, outcome::Blocked, rows::Member, sql::millis,
};
use super::{
    candidate::{Checked, active_lock, checked, limit_param},
    reason::{EXPIRED_REASON, GENERATIONS_EXHAUSTED_REASON},
};
use crate::youtube::DeliveryStatus;
use crate::youtube::lifecycle::{
    KAKAO_TERMINAL_REASONS, ReviveInput, RevivePolicy, Rule, evaluate_revive,
};
use crate::youtube::resolver::Outcome;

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
    pub revived: usize,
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

type RevivePage = (ReviveReport, ReviveCursor);

#[derive(Default)]
struct Reviving {
    next: ReviveCursor,
    transitions: Vec<Transition>,
    rules: Vec<Rule>,
    blocked: Vec<Blocked>,
}

struct ReviveScan {
    policy: RevivePolicy,
    at: SystemTime,
    lock_timeout: Duration,
}

impl Reviving {
    fn add(&mut self, scan: &ReviveScan, resolved: &Resolved) {
        match resolved.resolution {
            Err(reason) => self.blocked.push(resolved.blocked(reason)),
            Ok(Outcome::Failed) => self.revive(scan, &resolved.member),
            Ok(Outcome::Active | Outcome::Fulfilled | Outcome::Unresolved | Outcome::InFlight) => {}
        }
    }

    fn revive(&mut self, scan: &ReviveScan, member: &Member) {
        let input = ReviveInput {
            row: &member.delivery,
            outbox_never_sent: member.outbox_sent_at.is_none(),
            source_observed_at: member.outbox_created_at,
            active_lock: active_lock(member, scan.at, scan.lock_timeout),
        };
        if let Ok(decision) = evaluate_revive(scan.policy, input, scan.at) {
            self.transitions
                .push(decided(member.delivery.clone(), &decision, ""));
            self.rules.push(decision.rule);
        }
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
                    &DeliveryStatus::Failed.into_str(),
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
        let scan = ReviveScan {
            policy: batch.policy,
            at: candidates.at,
            lock_timeout: self.config.lock_timeout,
        };
        for resolved in resolve(&tx, candidates.rows).await? {
            reviving.add(&scan, &resolved);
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
            revived: reviving.transitions.len(),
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
        let policy = RevivePolicy::new(freshness).map_err(|error| conflict(&error.to_string()))?;
        if limit == 0 {
            return Err(conflict("limit must be positive"));
        }
        let batch = ReviveBatch {
            policy,
            limit,
            after: *cursor,
        };
        let driven = self
            .drive(&REVIVE_PLAN, None, || self.revive_attempt(batch))
            .await?;
        let (mut report, next) = driven.value.unwrap_or_else(|| {
            (
                ReviveReport {
                    result: ApplyResult::applied([]),
                    revived: 0,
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
