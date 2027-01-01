use std::collections::BTreeMap;
use std::time::{Duration, SystemTime};

use hololive_db::postgres::{Querier, Row, Statement};

use super::super::{error::StoreError, rows::column};
use crate::youtube::fence::{self, Observation};

pub(super) const CLAIM_DUE: Statement =
    Statement::asset(include_str!("../../queries/handoff_claim_due.sql"));

pub(super) const REQUEST_LOCK: Statement =
    Statement::asset(include_str!("../../queries/handoff_request_lock.sql"));

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct HandoffClaim {
    pub base_id: String,
    pub iris_request_id: String,
    pub generation: i32,
    pub message_hash: String,
    pub member_ids: Vec<i64>,
    pub sent_members: BTreeMap<i64, i64>,
    pub check_token: SystemTime,
    pub elapsed: Option<Duration>,
    pub attempt_count: i32,
    pub(super) claim_xid: String,
}

impl HandoffClaim {
    pub(super) fn decode(row: &Row) -> Result<Self, StoreError> {
        let sent_ids: Vec<i64> = column(row, 9)?;
        let versions: Vec<i64> = column(row, 10)?;
        if sent_ids.len() != versions.len() {
            return Err(StoreError::Invalid(format!(
                "scan youtube handoff claim: {} sent members with {} versions",
                sent_ids.len(),
                versions.len()
            )));
        }
        let elapsed: Option<i64> = column(row, 7)?;
        Ok(Self {
            base_id: column(row, 0)?,
            iris_request_id: column::<Option<String>>(row, 1)?.unwrap_or_default(),
            generation: column(row, 2)?,
            message_hash: column(row, 3)?,
            member_ids: column(row, 4)?,
            check_token: column(row, 5)?,
            claim_xid: column(row, 6)?,
            elapsed: elapsed.map(|ms| Duration::from_millis(u64::try_from(ms).unwrap_or_default())),
            attempt_count: column(row, 8)?,
            sent_members: sent_ids.into_iter().zip(versions).collect(),
        })
    }

    pub(super) fn validate(&self) -> Result<(), StoreError> {
        let invalid = if self.base_id.is_empty() || self.iris_request_id.is_empty() {
            "handoff claim has no admitted request"
        } else if self.member_ids.is_empty() {
            "handoff claim has no frozen members"
        } else {
            return Ok(());
        };
        Err(StoreError::Invalid(invalid.to_owned()))
    }

    pub(super) async fn lock_request(
        &self,
        querier: &impl Querier,
        action: &'static str,
    ) -> Result<(), StoreError> {
        let rows = querier
            .query(
                &REQUEST_LOCK,
                &[
                    &self.base_id,
                    &self.check_token,
                    &self.iris_request_id,
                    &self.generation,
                    &self.message_hash,
                    &self.member_ids,
                    &self.claim_xid,
                ],
            )
            .await?;
        let (token_matches, request_matches) = match rows.as_slice() {
            [] => return Ok(fence::check(action, &self.member_ids, &[])?),
            [row] => (column::<bool>(row, 0)?, column::<bool>(row, 1)?),
            _ => {
                return Err(StoreError::Invalid(format!(
                    "scan handoff fence: {} request rows",
                    rows.len()
                )));
            }
        };
        if token_matches && request_matches {
            return Ok(());
        }
        let observed: Vec<Observation> = self
            .member_ids
            .iter()
            .map(|&id| Observation {
                id,
                status: String::new(),
                status_matches: true,
                owner_matches: true,
                version_matches: token_matches,
                lease_valid: true,
                membership_matches: true,
                members_non_terminal: true,
                request_matches,
                applied: false,
            })
            .collect();
        Ok(fence::check(action, &self.member_ids, &observed)?)
    }
}

pub(super) fn at_least_millisecond(span: Duration) -> bool {
    span >= Duration::from_millis(1)
}
