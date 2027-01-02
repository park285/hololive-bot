use hololive_collector_core::collecterr::CollectError;
use hololive_collector_core::collection::RunInput;
use hololive_model::contracts::sourceobservation::{
    CollectionErrorCode, Completeness, Continuity, FailureClass,
};

use crate::Pagination;

pub(super) const MAX_RESULTS_PER_PAGE: u32 = 10;

pub fn pagination_of(page: Pagination) -> Result<(Completeness, Continuity), CollectError> {
    page.quality().map_err(|error| {
        CollectError::new(
            CollectionErrorCode::HelperProtocolMismatch,
            FailureClass::Protocol,
            error,
        )
    })
}

pub(super) fn max_pages(input: &RunInput) -> u32 {
    u32::try_from(input.max_pages()).unwrap_or(u32::MAX)
}
