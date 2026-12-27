pub mod app;
mod decision;
mod executor;
mod metrics;
mod profile;
mod registry;
mod retry;
mod scheduler;
mod tracker;
mod validation;
mod workers;

use std::collections::BTreeMap;

use hololive_model::contracts::sourceobservation::{
    Completeness, Continuity, Envelope, LeaseProof, ObservationKind as Kind, Provider,
};

fn observation(provider: Provider, kind: Kind, subject: &str, lease: &LeaseProof) -> Envelope {
    Envelope {
        provider,
        observation_kind: kind,
        subject_key: subject.to_owned(),
        observation_key: String::new(),
        schema_version: 1,
        contract_generation: 2,
        scheduled_for: lease.scheduled_for,
        observed_at: lease.scheduled_for,
        source_event_at: None,
        scope_sha256: String::new(),
        completeness: Completeness::Complete,
        continuity: Continuity::Contiguous,
        payload: "{}".to_owned(),
        schedule_observed_at: BTreeMap::new(),
        payload_sha256: String::new(),
        evidence_sha256: String::new(),
        collector_instance: lease.owner_instance.clone(),
        lease: lease.clone(),
    }
}
