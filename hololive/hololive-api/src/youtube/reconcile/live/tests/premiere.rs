use std::time::SystemTime;

use hololive_shared::contracts::sourceobservation::sha256_hex;

use super::super::{ConfirmedPremiereFact, PremiereConflict, State, merge_confirmed_premieres};
use super::{at, hours, minutes, stored, with_session};
use crate::youtube::model::LiveStatus;
use crate::youtube::reconcile::Outcome;

fn premiere_fact(
    scheduled_at: Option<SystemTime>,
    effective_at: SystemTime,
    received_at: SystemTime,
) -> ConfirmedPremiereFact {
    ConfirmedPremiereFact {
        video_id: "vid-a".to_owned(),
        channel_id: "UC_PREMIERE".to_owned(),
        title: "Premiere title".to_owned(),
        scheduled_at,
        effective_at,
        received_at,
    }
}

fn outcomes(decision: &super::super::PremiereDecision) -> Vec<Outcome> {
    decision
        .applications
        .iter()
        .map(|application| application.outcome)
        .collect()
}

#[test]
fn a_confirmed_premiere_creates_an_upcoming_session() {
    let scheduled = at("2026-08-30T03:00:00Z");
    let received = scheduled - hours(1);
    let decision = merge_confirmed_premieres(
        State::default(),
        &[premiere_fact(
            Some(scheduled),
            received - minutes(1),
            received,
        )],
    );
    let session = &decision.sessions[0];
    assert_eq!(decision.sessions.len(), 1);
    assert_eq!(
        (session.channel_id.as_str(), session.status),
        ("UC_PREMIERE", LiveStatus::Upcoming)
    );
    assert_eq!(
        (session.title.as_str(), session.scheduled_start_time),
        ("Premiere title", Some(scheduled))
    );
    assert_eq!(
        (session.last_seen_at, session.is_premiere),
        (received, Some(true))
    );
    assert_eq!(decision.conflicts.len(), 0);
    assert_eq!(outcomes(&decision), [Outcome::Applied]);
}

#[test]
fn a_confirmed_premiere_only_fills_an_unknown_classification() {
    let scheduled = at("2026-08-30T03:00:00Z");
    let seen = scheduled + hours(2);
    let mut existing = stored(LiveStatus::Ended, seen);
    existing.channel_id = "UC_PREMIERE".to_owned();
    existing.title = "Live-owned title".to_owned();
    existing.scheduled_start_time = Some(scheduled);
    let mut expected = existing.clone();
    expected.is_premiere = Some(true);
    let mut other = premiere_fact(
        Some(scheduled + hours(24)),
        seen + hours(23),
        seen + hours(24),
    );
    other.channel_id = "UC_OTHER".to_owned();
    other.title = "Content title".to_owned();
    let decision = merge_confirmed_premieres(with_session(existing), &[other]);
    assert_eq!(decision.sessions, [expected]);
}

#[test]
fn a_known_classification_is_a_replay_or_a_conflict() {
    for (known, outcome) in [(true, Outcome::Replay), (false, Outcome::ConflictKeep)] {
        let mut existing = stored(LiveStatus::Live, SystemTime::UNIX_EPOCH);
        existing.is_premiere = Some(known);
        let fact = premiere_fact(None, SystemTime::UNIX_EPOCH, SystemTime::UNIX_EPOCH);
        let decision = merge_confirmed_premieres(with_session(existing), &[fact]);
        assert_eq!(decision.sessions.len(), 0);
        assert_eq!(outcomes(&decision), [outcome]);
        let expected: Vec<PremiereConflict> = if known {
            Vec::new()
        } else {
            vec![PremiereConflict {
                video_id: "vid-a".to_owned(),
                existing_value_sha256: sha256_hex(b"false"),
                attempted_value_sha256: sha256_hex(b"true"),
            }]
        };
        assert_eq!(decision.conflicts, expected);
    }
    assert_eq!(PremiereConflict::FIELD_NAME, "is_premiere");
}
