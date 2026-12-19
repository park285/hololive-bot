use std::collections::BTreeMap;
use std::time::{Duration, SystemTime, UNIX_EPOCH};

use hololive_model::contracts::sourceobservation::LeaseProof;
use hololive_model::contracts::sourceobservation::{
    Completeness, Continuity, GlobalChannelCoverageV1, LIVE_SNAPSHOT_METADATA_CONTRACT_GENERATION,
    LiveFiltersV1, LiveSessionV1, LiveSnapshotV1, ObservationKind, Provider, marshal_payload_v1,
};
use hololive_shared::rfc3339::Timestamp;
use hololive_youtube_canonical::model::{LiveStatus, system_time};
use hololive_youtube_reconcile::live::{Evidence, State, reduce};

use super::super::Observation;
use super::super::consumer::live::evidence;
use super::live::{VIDEO, session};
use super::support::{CHANNEL, Spec, at, envelope, proof, shift};

fn snapshot_payload(sessions: Vec<LiveSessionV1>) -> String {
    let mut statuses: Vec<String> = sessions.iter().map(|fact| fact.status.clone()).collect();
    statuses.dedup();
    marshal_payload_v1(&LiveSnapshotV1 {
        sessions,
        coverage: GlobalChannelCoverageV1 {
            requested_channel_ids: vec![CHANNEL.to_owned()],
            group_key: String::new(),
            filters: LiveFiltersV1 { statuses },
        },
        query: None,
    })
    .expect("live payload")
}

fn observe(provider: Provider, slot: Timestamp, sessions: Vec<LiveSessionV1>) -> Observation {
    let admitted = sessions
        .iter()
        .cloned()
        .map(|fact| LiveSessionV1 {
            schedule_observed_at: None,
            ..fact
        })
        .collect();
    let payload = snapshot_payload(admitted);
    let spec = Spec {
        provider: Provider::Holodex,
        kind: ObservationKind::LiveSnapshot,
        subject: CHANNEL,
        completeness: Completeness::Complete,
        continuity: Continuity::Contiguous,
    };
    let lease = proof("live", CHANNEL, 1);
    let mut envelope = envelope(
        &spec,
        &LeaseProof {
            scheduled_for: slot,
            ..lease
        },
        payload,
        LIVE_SNAPSHOT_METADATA_CONTRACT_GENERATION,
    );
    envelope.provider = provider;
    envelope.payload = snapshot_payload(sessions);
    let slot = system_time(slot);
    Observation {
        id: 1,
        envelope,
        received_at: slot,
        attempt_count: 0,
        lease_owner: String::new(),
        lease_token: String::new(),
        lease_expires_at: UNIX_EPOCH,
        effective_at: slot,
        source_event_fallback: false,
    }
}

fn live_evidence(observation: &Observation) -> Evidence {
    evidence(observation).expect("live evidence")
}

#[test]
fn holodex_live_without_actual_start_does_not_advance_start_state() {
    let slot = at("2026-08-29T09:14:44Z");
    let observation = observe(Provider::Holodex, slot, vec![session("LIVE")]);
    let evidence = live_evidence(&observation);
    let state = State {
        sessions: BTreeMap::new(),
        absence_slots: Vec::new(),
        pending_ends: BTreeMap::new(),
    };
    let decision = reduce(state, &evidence, Duration::ZERO, system_time(slot)).expect("reduce");
    let reduced: Vec<_> = decision
        .sessions
        .iter()
        .map(|state| {
            (
                state.status,
                state.started_at,
                state.live_first_seen_at,
                state.clock.last_live_positive_at,
            )
        })
        .collect();
    assert_eq!(
        (evidence.sessions[0].live_start_confirmed, reduced),
        (false, vec![(LiveStatus::Upcoming, None, None, None)])
    );
}

#[test]
fn live_start_confirmation_depends_on_provider_and_actual_start() {
    let slot = at("2026-08-29T10:00:00Z");
    let cases = [
        (Provider::YouTubeJs, None, true),
        (Provider::Holodex, None, false),
        (Provider::Holodex, Some(slot), true),
        (Provider::HololiveOfficial, None, false),
    ];
    for (provider, started_at, want) in cases {
        let fact = LiveSessionV1 {
            started_at,
            ..session("LIVE")
        };
        let evidence = live_evidence(&observe(provider, slot, vec![fact]));
        assert_eq!(
            evidence.sessions[0].live_start_confirmed, want,
            "{provider:?} started_at={started_at:?}"
        );
    }
}

fn upcoming(video_id: &str, scheduled: Timestamp) -> LiveSessionV1 {
    LiveSessionV1 {
        video_id: video_id.to_owned(),
        scheduled_at: Some(scheduled),
        ..session("UPCOMING")
    }
}

#[test]
fn live_evidence_carries_reused_schedule_observation_time() {
    let slot = at("2026-11-06T01:04:00Z");
    let reused = super::support::back(slot, Duration::from_secs(240));
    let fact = LiveSessionV1 {
        schedule_observed_at: Some(reused),
        ..upcoming(VIDEO, shift(slot, Duration::from_hours(10)))
    };
    let evidence = live_evidence(&observe(Provider::YouTubeJs, slot, vec![fact]));
    assert_eq!(
        evidence.sessions[0].schedule_observed_at,
        Some(system_time(reused))
    );
}

#[test]
fn live_evidence_reads_relocated_schedule_observation_time() {
    let slot = at("2026-11-06T01:04:00Z");
    let reused = super::support::back(slot, Duration::from_secs(240));
    let sessions = vec![
        upcoming(VIDEO, shift(slot, Duration::from_hours(10))),
        upcoming("vid-fresh", shift(slot, Duration::from_hours(11))),
    ];
    let mut observation = observe(Provider::YouTubeJs, slot, sessions);
    observation.envelope.schedule_observed_at = BTreeMap::from([(VIDEO.to_owned(), reused)]);
    let evidence = live_evidence(&observation);
    let observed: Vec<Option<SystemTime>> = evidence
        .sessions
        .iter()
        .map(|fact| fact.schedule_observed_at)
        .collect();
    assert_eq!(observed, [Some(system_time(reused)), None]);
}
