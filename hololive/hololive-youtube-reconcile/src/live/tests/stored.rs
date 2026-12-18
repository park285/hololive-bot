use std::time::{Duration, SystemTime};

use hololive_model::contracts::sourceobservation::{Completeness, Continuity};
use hololive_youtube_canonical::model::LiveStatus;

use super::super::{FactStatus, LifecycleOrigin, State, reduce};
use super::{
    CHANNEL, Grade, VIDEO, at, complete, end_a, fact, first_absence, hours, live_a, minutes,
    reduce_all, second_absence, session_of, snapshot, stored, upcoming_a, with_session,
};

fn stored_at() -> SystemTime {
    at("2026-08-14T01:30:00Z")
}

#[test]
fn a_same_time_observation_keeps_stored_metadata() {
    let scheduled = stored_at() + hours(1);
    let mut existing = stored(LiveStatus::Upcoming, stored_at());
    existing.title = "stored title".to_owned();
    existing.title_observed_at = Some(stored_at());
    existing.scheduled_start_time = Some(scheduled);
    existing.schedule_observed_at = Some(stored_at());
    existing.clock.last_upcoming_positive_at = Some(stored_at() - minutes(1));
    let mut same_time = fact(FactStatus::Upcoming);
    same_time.title = "same-time title".to_owned();
    same_time.scheduled_at = Some(scheduled + hours(1));
    let got = reduce_all(
        &with_session(existing),
        &[complete(2, stored_at(), vec![same_time])],
        Duration::ZERO,
    );
    let session = session_of(&got);
    assert_eq!(
        (session.title.as_str(), session.scheduled_start_time),
        ("stored title", Some(scheduled))
    );
}

#[test]
fn a_live_session_never_returns_to_upcoming() {
    let mut existing = stored(LiveStatus::Live, stored_at());
    existing.status_observed_at = Some(stored_at());
    existing.clock.last_live_positive_at = Some(stored_at());
    existing.clock.last_live_positive_seen_at = Some(stored_at());
    let upcoming = complete(
        2,
        stored_at() + minutes(1),
        vec![fact(FactStatus::Upcoming)],
    );
    let got = reduce_all(&with_session(existing), &[upcoming], hours(1));
    let session = session_of(&got);
    assert_eq!(
        (session.status, session.status_observed_at),
        (LiveStatus::Live, Some(stored_at()))
    );
}

#[test]
fn a_positive_keeps_the_stored_channel_and_fills_an_empty_one() {
    let mut existing = stored(LiveStatus::Upcoming, stored_at());
    existing.channel_id = "UC_STORED".to_owned();
    existing.clock.last_upcoming_positive_at = Some(stored_at());
    existing.clock.last_upcoming_positive_seen_at = Some(stored_at());
    let got = reduce_all(&with_session(existing), &[live_a()], hours(1));
    assert_eq!(session_of(&got).channel_id, "UC_STORED");

    let mut head_only = stored(LiveStatus::Upcoming, SystemTime::UNIX_EPOCH);
    head_only.channel_id = String::new();
    head_only.lifecycle_origin = LifecycleOrigin::MetadataOnly;
    head_only.present = false;
    head_only.head_present = true;
    let got = reduce_all(&with_session(head_only), &[live_a()], hours(1));
    assert_eq!(session_of(&got).channel_id, CHANNEL);
}

#[test]
fn an_end_keeps_the_stored_session_end_time() {
    let legacy_end = stored_at() - hours(1);
    let positive = live_a();
    let mut existing = stored(LiveStatus::Live, positive.received_at);
    existing.head_present = true;
    existing.ended_at = Some(legacy_end);
    existing.clock.last_live_positive_at = Some(positive.effective_at);
    existing.clock.last_live_positive_seen_at = Some(positive.received_at);
    let end = end_a();
    let got = reduce_all(
        &with_session(existing),
        std::slice::from_ref(&end),
        Duration::ZERO,
    );
    let session = session_of(&got);
    assert_eq!(
        (session.status, session.ended_at),
        (LiveStatus::Ended, Some(legacy_end))
    );
    assert_eq!(session.clock.ended_at, Some(end.effective_at));
}

#[test]
fn absences_cannot_start_tracking_metadata_or_legacy_sessions() {
    for origin in [
        LifecycleOrigin::MetadataOnly,
        LifecycleOrigin::LegacyUnknown,
    ] {
        for status in [LiveStatus::Upcoming, LiveStatus::Live] {
            let mut existing = stored(status, at("2020-01-01T00:00:00Z"));
            existing.lifecycle_origin = origin;
            let state = with_session(existing);
            for evidence in [first_absence(), second_absence(Duration::ZERO)] {
                let decision = reduce(
                    state.clone(),
                    &evidence,
                    Duration::ZERO,
                    evidence.received_at,
                )
                .expect("reduce");
                assert!(
                    decision.sessions.is_empty() && decision.pending_ends.is_empty(),
                    "{origin:?} {status:?}"
                );
            }
        }
    }
}

#[test]
fn a_positive_promotes_metadata_and_legacy_sessions_to_observed() {
    for origin in [
        LifecycleOrigin::MetadataOnly,
        LifecycleOrigin::LegacyUnknown,
    ] {
        for evidence in [upcoming_a(), live_a()] {
            let mut existing = stored(LiveStatus::Upcoming, SystemTime::UNIX_EPOCH);
            existing.lifecycle_origin = origin;
            let decision = reduce(
                with_session(existing),
                &evidence,
                Duration::ZERO,
                evidence.received_at,
            )
            .expect("reduce");
            assert_eq!(decision.sessions.len(), 1);
            assert_eq!(
                decision.sessions[0].lifecycle_origin,
                LifecycleOrigin::Observed
            );
            if evidence.sessions[0].status == FactStatus::Upcoming {
                assert_eq!(decision.sessions[0].clock.last_live_positive_at, None);
            }
        }
    }
}

#[test]
fn an_unconfirmed_live_fact_stays_metadata_only() {
    let mut waiting = fact(FactStatus::Live);
    waiting.live_start_confirmed = false;
    let evidence = snapshot(
        1,
        live_a().received_at,
        Grade(Completeness::Partial, Continuity::Contiguous),
        vec![waiting],
    );
    let decision = reduce(
        State::default(),
        &evidence,
        Duration::ZERO,
        evidence.received_at,
    )
    .expect("reduce");
    let session = &decision.sessions[0];
    assert_eq!(
        (session.video_id.as_str(), session.lifecycle_origin),
        (VIDEO, LifecycleOrigin::MetadataOnly)
    );
    assert_eq!(
        (
            session.clock.last_live_positive_at,
            session.clock.last_upcoming_positive_at
        ),
        (None, None)
    );
}
