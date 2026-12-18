use std::collections::HashSet;

use hololive_collector_core::collecterr::CollectError;
use hololive_collector_core::collection::{CollectResult, JobMembership, RunInput};
use hololive_model::contracts::sourceobservation::{CollectionErrorCode, Envelope, FailureClass};

pub fn validate_result(input: &RunInput, result: &CollectResult) -> Result<(), CollectError> {
    let mut seen = HashSet::new();
    for envelope in result.output().observations() {
        validate_envelope(input, envelope)?;
        let binding = (
            envelope.provider,
            envelope.observation_kind,
            envelope.subject_key.as_str(),
        );
        if !seen.insert(binding) {
            return Err(invariant("checkpoint binding is duplicated"));
        }
    }
    let job = input.job();
    let foreign = result
        .partial_failure()
        .is_some_and(|partial| partial.failed_kinds().iter().any(|kind| !job.emits(*kind)));
    if foreign {
        return Err(invariant(
            "partial failed kind is outside the job contract or overlaps output",
        ));
    }
    Ok(())
}

fn validate_envelope(input: &RunInput, envelope: &Envelope) -> Result<(), CollectError> {
    if !contract_bound(input, envelope) || !lease_bound(input, envelope) {
        return Err(invariant(
            "observation lease or contract binding is invalid",
        ));
    }
    if input.generation(envelope.observation_kind).ok() != Some(envelope.contract_generation) {
        return Err(invariant("observation contract generation is invalid"));
    }
    if input.job().membership() == JobMembership::ExactSubject
        && envelope.subject_key != input.subject()
    {
        return Err(invariant(
            "observation subject does not match exact-subject lease",
        ));
    }
    Ok(())
}

fn contract_bound(input: &RunInput, envelope: &Envelope) -> bool {
    let job = input.job();
    envelope.provider == job.provider()
        && job.emits(envelope.observation_kind)
        && envelope.contract_generation > 0
}

fn lease_bound(input: &RunInput, envelope: &Envelope) -> bool {
    let lease = input.lease();
    envelope.lease == *lease
        && envelope.collector_instance == lease.owner_instance
        && envelope.scheduled_for == lease.scheduled_for
}

fn invariant(message: &str) -> CollectError {
    CollectError::new(
        CollectionErrorCode::InternalInvariant,
        FailureClass::Internal,
        format!("collection_internal_invariant: {message}"),
    )
}
