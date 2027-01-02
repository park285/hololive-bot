use super::super::apply::Transition;
use super::super::error::StoreError;
use super::super::resolved::Resolved;
use crate::youtube::DeliveryStatus;
use crate::youtube::resolver::Outcome;

pub const EXPIRED_REASON: &str = "delivery freshness expired";

pub const STALE_SENDING_REASON: &str = "stale sending; external send outcome unknown";

pub const GENERATIONS_EXHAUSTED_REASON: &str = "client request id generations exhausted";

pub(super) fn expired(resolved: &Resolved) -> Result<Option<Transition>, StoreError> {
    const ACTION: &str = "expire pending";
    match resolved.resolution {
        Err(_) => Ok(None),
        Ok(Outcome::Fulfilled) => resolved.fulfilled(ACTION),
        Ok(Outcome::Unresolved) => resolved.unresolved(ACTION),
        Ok(Outcome::Active) => Ok(Some(Transition::terminal(
            resolved.member.delivery.clone(),
            DeliveryStatus::Failed,
            EXPIRED_REASON,
        ))),
        Ok(Outcome::InFlight | Outcome::Failed) => Err(resolved.unexpected(ACTION)),
    }
}
