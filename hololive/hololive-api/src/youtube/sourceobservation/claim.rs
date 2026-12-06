use std::time::{Duration, Instant};

use aws_lc_rs::rand::{SecureRandom, SystemRandom};
use hololive_shared::contracts::sourceobservation::ObservationKind;
use hololive_shared::postgres::{Querier, Row, Statement};
use hololive_shared::youtube::hex;
use workercontract::QueueValues;

use super::error::{Error, Invalid};
use super::failure::{ATTEMPTS_EXHAUSTED, REPLAY_EPOCH_EXPIRED};
use super::observation::vocabulary;
use super::types::{Claim, ClaimOptions, ClaimWork, ClaimedBatch, MAX_ATTEMPTS};
use super::{CLAIM_OBSERVATIONS, READY_SNAPSHOT, Repository, begin, column, finish};

const CLAIM_DEAD_LETTER: Statement =
    Statement::asset(include_str!("queries/repository_claim_dead_letter.sql"));
const ENSURE_CLAIM_BUDGET: Statement =
    Statement::asset(include_str!("queries/ensure_claim_budget.sql"));

const CLAIM: &str = "claim source observations";
const PROBE: &str = "probe source observation claim";
const BUDGET: &str = "ensure source observation claim budget";
const SNAPSHOT: &str = "snapshot source observation ready queue";

impl Repository {
    pub async fn claim_batch(
        &self,
        options: &ClaimOptions,
        deadline: Instant,
    ) -> Result<ClaimedBatch, Error> {
        options.validate().map_err(Error::invalid(CLAIM))?;
        let token = lease_token()?;
        let mut lease = self.lease(deadline, CLAIM).await?;
        let tx = begin(&mut lease, CLAIM).await?;
        let claims = claim_observations(&tx, options, &token).await;
        let claims = finish(tx, CLAIM, claims).await?;
        Ok(ClaimedBatch {
            consumer_name: options.consumer_name.clone(),
            claims,
        })
    }

    pub async fn probe_claim(
        &self,
        options: &ClaimOptions,
        deadline: Instant,
    ) -> Result<(), Error> {
        options.validate().map_err(Error::invalid(PROBE))?;
        let token = lease_token()?;
        let mut lease = self.lease(deadline, PROBE).await?;
        let tx = begin(&mut lease, PROBE).await?;
        let claimed = claim_observations(&tx, options, &token).await;
        let rolled_back = tx.rollback().await.map_err(Error::query(PROBE));
        claimed.and(rolled_back).map(drop)
    }

    pub async fn ready_snapshot(
        &self,
        kinds: &[ObservationKind],
        max_attempts: i16,
        deadline: Instant,
    ) -> Result<QueueValues, Error> {
        let names: Vec<&str> = kinds.iter().map(|kind| kind.as_str()).collect();
        let lease = self.lease(deadline, SNAPSHOT).await?;
        let row = lease
            .query_one(&READY_SNAPSHOT, &[&names, &max_attempts])
            .await
            .map_err(Error::query(SNAPSHOT))?;
        let depth: i64 = column(&row, 0, SNAPSHOT)?;
        let age: f64 = column(&row, 1, SNAPSHOT)?;
        Ok(QueueValues {
            depth: depth.unsigned_abs(),
            oldest_queued_age: Duration::try_from_secs_f64(age).unwrap_or_default(),
        })
    }

    pub async fn ensure_claim_budget(
        &self,
        claim: &Claim,
        transaction_timeout: Duration,
        deadline: Instant,
    ) -> Result<(), Error> {
        claim.validate().map_err(Error::invalid(BUDGET))?;
        if !(Duration::from_secs(1)..=Duration::from_mins(1)).contains(&transaction_timeout) {
            return Err(Error::invalid(BUDGET)(Invalid::BudgetTimeout));
        }
        let lease = self.control_lease(deadline, BUDGET).await?;
        let budget = millis(transaction_timeout * 2);
        lease
            .query_opt(
                &ENSURE_CLAIM_BUDGET,
                &[&claim.observation_id, &claim.lease_token, &budget],
            )
            .await
            .map_err(Error::query(BUDGET))?
            .map(drop)
            .ok_or(Error::ClaimLost)
    }
}

pub(super) fn millis(duration: Duration) -> i64 {
    i64::try_from(duration.as_millis()).unwrap_or(i64::MAX)
}

fn lease_token() -> Result<String, Error> {
    let mut token = [0_u8; 32];
    SystemRandom::new()
        .fill(&mut token)
        .map_err(|_| Error::Inconsistent("claim source observations: create lease token"))?;
    Ok(hex(&token))
}

async fn claim_observations(
    querier: &impl Querier,
    options: &ClaimOptions,
    token: &str,
) -> Result<Vec<ClaimWork>, Error> {
    let kinds: Vec<&str> = options.kinds.iter().map(|kind| kind.as_str()).collect();
    let limit = i64::try_from(options.limit).unwrap_or(i64::MAX);
    let lease = millis(options.lease_duration);
    let rows = querier
        .query(
            &CLAIM_OBSERVATIONS,
            &[
                &kinds,
                &limit,
                &options.lease_owner,
                &token,
                &lease,
                &MAX_ATTEMPTS,
            ],
        )
        .await
        .map_err(Error::query(CLAIM))?;
    let mut claims = Vec::with_capacity(options.limit);
    let mut terminal = Terminal::default();
    for row in &rows {
        match claim_row(row)? {
            ClaimRow::Claimed(work) => claims.push(work),
            ClaimRow::Terminal(id, code) => terminal.push(id, code),
        }
    }
    terminal.dead_letter(querier).await?;
    Ok(claims)
}

enum ClaimRow {
    Claimed(ClaimWork),
    Terminal(i64, &'static str),
}

fn claim_row(row: &Row) -> Result<ClaimRow, Error> {
    let id: i64 = column(row, 0, CLAIM)?;
    let claimed: bool = column(row, 1, CLAIM)?;
    let attempt_count: i16 = column(row, 5, CLAIM)?;
    if !claimed {
        let rejected: bool = column(row, 6, CLAIM)?;
        return terminal_code(rejected, attempt_count)
            .map(|code| ClaimRow::Terminal(id, code))
            .ok_or(Error::TerminalReasonMissing(id));
    }
    let token: Option<String> = column(row, 2, CLAIM)?;
    let kind: Option<String> = column(row, 3, CLAIM)?;
    let subject: Option<String> = column(row, 4, CLAIM)?;
    let (Some(lease_token), Some(kind), Some(subject_key)) =
        (token, kind.as_deref().and_then(vocabulary), subject)
    else {
        return Err(Error::ClaimedRowIncomplete(id));
    };
    Ok(ClaimRow::Claimed(ClaimWork {
        attempt_count,
        observation_id: id,
        lease_token,
        kind,
        subject_key,
    }))
}

pub(super) const fn terminal_code(
    replay_rejected: bool,
    attempt_count: i16,
) -> Option<&'static str> {
    if replay_rejected {
        Some(REPLAY_EPOCH_EXPIRED)
    } else if attempt_count >= MAX_ATTEMPTS {
        Some(ATTEMPTS_EXHAUSTED)
    } else {
        None
    }
}

#[derive(Default)]
struct Terminal {
    ids: Vec<i64>,
    codes: Vec<&'static str>,
}

impl Terminal {
    fn push(&mut self, id: i64, code: &'static str) {
        self.ids.push(id);
        self.codes.push(code);
    }

    async fn dead_letter(&self, querier: &impl Querier) -> Result<(), Error> {
        if self.ids.is_empty() {
            return Ok(());
        }
        let applied = querier
            .execute(&CLAIM_DEAD_LETTER, &[&self.ids, &self.codes])
            .await
            .map_err(Error::query(
                "claim source observations: dead letter terminal rows",
            ))?;
        if usize::try_from(applied).ok() != Some(self.ids.len()) {
            return Err(Error::DeadLetterShortfall {
                applied,
                expected: self.ids.len(),
            });
        }
        Ok(())
    }
}
