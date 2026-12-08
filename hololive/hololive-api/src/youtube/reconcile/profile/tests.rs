use std::time::{Duration, SystemTime};

use hololive_shared::contracts::sourceobservation::{Provider, sha256_hex};

use super::normalize::joined_date;
use super::{
    CanonicalField, Conflict, Decision, Evidence, Policy, ProfileField, ReduceError, Sample, State,
    reduce,
};
use crate::youtube::model::system_time;
use crate::youtube::reconcile::{Application, EntityKind, Outcome};

const CHANNEL: &str = "UC_TEST";
const DESCRIPTION: &str = "hello";

fn t1() -> SystemTime {
    system_time(
        "2026-08-14T01:00:00Z"
            .parse::<hololive_shared::rfc3339::Timestamp>()
            .expect("t1"),
    )
}

fn t2() -> SystemTime {
    t1() + Duration::from_hours(6)
}

fn sample(at: SystemTime) -> Sample {
    Sample {
        channel_id: CHANNEL.to_owned(),
        provider: Provider::YouTubeJs,
        handle: None,
        description: None,
        country: None,
        joined_date: None,
        complete: true,
        observation_id: 0,
        scheduled_for: at,
        effective_at: at,
        received_at: at,
    }
}

fn observed(id: i64, sample: Sample) -> Evidence {
    Evidence {
        observation_id: id,
        provider: Provider::YouTubeJs,
        sample,
    }
}

fn profile(id: i64, at: SystemTime, description: Option<&str>, joined: Option<&str>) -> Evidence {
    observed(
        id,
        Sample {
            description: description.map(str::to_owned),
            joined_date: joined.map(str::to_owned),
            ..sample(at)
        },
    )
}

fn reduce_all(evidence: Vec<Evidence>, policy: Policy) -> Decision {
    let mut state = State::default();
    let mut last = None;
    for evidence in evidence {
        let channel_id = evidence.sample.channel_id.clone();
        let decision = reduce(&state, evidence, policy).expect("reduce");
        state = State {
            channel_id,
            head: decision.head.clone(),
        };
        last = Some(decision);
    }
    last.expect("at least one evidence")
}

fn app(field: &str, outcome: Outcome) -> Application {
    Application::new(
        EntityKind::ChannelProfile,
        format!("{CHANNEL}/{field}"),
        outcome,
    )
}

fn stable_policy() -> Policy {
    Policy {
        clear_min_observations: 2,
        clear_stability: Duration::from_hours(1),
    }
}

fn value(field: &CanonicalField) -> Option<&str> {
    field.value.as_deref()
}

#[test]
fn a_first_observation_applies_every_present_field() {
    let first = observed(
        1,
        Sample {
            handle: Some(" @one ".to_owned()),
            description: Some(DESCRIPTION.to_owned()),
            country: Some("jp".to_owned()),
            joined_date: Some("2019-01-02".to_owned()),
            ..sample(t1())
        },
    );
    let decision = reduce(&State::default(), first, Policy::default()).expect("reduce");
    assert!(decision.write_head);
    assert_eq!(decision.head.channel_id, CHANNEL);
    assert_eq!(value(&decision.head.handle), Some("@one"));
    assert_eq!(value(&decision.head.country), Some("JP"));
    assert_eq!(decision.head.joined_date.effective_at, Some(t1()));
    assert_eq!(
        (decision.sample.observation_id, decision.sample.provider),
        (1, Provider::YouTubeJs)
    );
    let fields = ["handle", "description", "country", "joined_date"];
    assert_eq!(
        decision.applications,
        fields.map(|field| app(field, Outcome::Applied))
    );
}

#[test]
fn an_absent_field_never_clears_and_records_nothing() {
    let decision = reduce_all(
        vec![
            profile(1, t1(), Some(DESCRIPTION), Some("2019-01-02")),
            profile(2, t2(), None, None),
        ],
        Policy::default(),
    );
    assert_eq!(value(&decision.head.description), Some(DESCRIPTION));
    assert_eq!(decision.applications, []);
    assert!(!decision.write_head);
}

#[test]
fn the_same_value_again_records_nothing() {
    let decision = reduce_all(
        vec![
            profile(1, t1(), Some(DESCRIPTION), None),
            profile(2, t2(), Some(DESCRIPTION), None),
        ],
        Policy::default(),
    );
    assert_eq!(decision.applications, []);
}

type Summary<'a> = (Option<&'a str>, i16, &'a [Application]);

fn description(decision: &Decision) -> Summary<'_> {
    let field = &decision.head.description;
    (value(field), field.empty_slots, &decision.applications)
}

#[test]
fn an_explicit_empty_clears_only_after_stable_repeated_observations() {
    let seed = profile(1, t1(), Some(DESCRIPTION), None);
    let empty = profile(2, t2(), Some(""), None);
    let later = profile(3, t2() + Duration::from_hours(2), Some(""), None);
    let disabled = reduce_all(vec![seed.clone(), empty.clone()], Policy::default());
    let pending = reduce_all(vec![seed.clone(), empty.clone()], stable_policy());
    let cleared = reduce_all(vec![seed, empty, later], stable_policy());
    let cases = [
        (&disabled, Some(DESCRIPTION), 0, Outcome::ClearDisabled),
        (&pending, Some(DESCRIPTION), 1, Outcome::ClearPending),
        (&cleared, Some(""), 0, Outcome::Cleared),
    ];
    for (decision, kept, slots, outcome) in cases {
        let expected = [app("description", outcome)];
        assert_eq!(description(decision), (kept, slots, expected.as_slice()));
    }
}

#[test]
fn the_same_empty_slot_is_counted_once() {
    let seed = profile(1, t1(), Some(DESCRIPTION), None);
    let empty = profile(2, t2(), Some(""), None);
    let decision = reduce_all(vec![seed, empty.clone(), empty], stable_policy());
    assert_eq!(decision.head.description.empty_slots, 1);
    assert!(!decision.write_head);
}

#[test]
fn an_incomplete_empty_observation_stays_pending() {
    let seed = profile(1, t1(), Some(DESCRIPTION), None);
    let mut partial = profile(2, t2(), Some(""), None);
    partial.sample.complete = false;
    let decision = reduce_all(vec![seed, partial], stable_policy());
    assert_eq!(decision.head.description.empty_slots, 0);
    assert_eq!(
        decision.applications,
        [app("description", Outcome::ClearPending)]
    );
}

#[test]
fn a_new_value_resets_the_empty_streak() {
    let seed = profile(1, t1(), Some(DESCRIPTION), None);
    let empty = profile(2, t2(), Some(""), None);
    let refilled = profile(3, t2() + Duration::from_hours(1), Some("again"), None);
    let decision = reduce_all(vec![seed, empty, refilled], stable_policy());
    assert_eq!(value(&decision.head.description), Some("again"));
    assert_eq!(decision.head.description.empty_slots, 0);
    assert_eq!(decision.head.description.empty_first_received_at, None);
}

#[test]
fn the_unchanged_value_ending_an_empty_streak_is_persisted() {
    let seed = profile(1, t1(), Some(DESCRIPTION), None);
    let empty = profile(2, t2(), Some(""), None);
    let same = profile(3, t2() + Duration::from_hours(1), Some(DESCRIPTION), None);
    let decision = reduce_all(vec![seed, empty, same], stable_policy());
    assert_eq!(decision.head.description.empty_slots, 0);
    assert!(
        decision.write_head,
        "the reset streak must reach the database"
    );
}

#[test]
fn an_older_value_keeps_the_empty_streak() {
    let seed = profile(1, t1(), Some(DESCRIPTION), None);
    let empty = profile(2, t2(), Some(""), None);
    let older = profile(
        3,
        t1() - Duration::from_hours(1),
        Some("older"),
        Some("2019-01-02"),
    );
    let decision = reduce_all(vec![seed, empty, older], stable_policy());
    assert_eq!(value(&decision.head.description), Some(DESCRIPTION));
    assert_eq!(decision.head.description.empty_slots, 1);
    assert!(
        decision
            .applications
            .contains(&app("description", Outcome::OlderRetained)),
        "{:?}",
        decision.applications
    );
}

#[test]
fn a_joined_date_change_is_a_recorded_conflict() {
    let decision = reduce_all(
        vec![
            profile(1, t1(), None, Some("2019-01-02")),
            profile(2, t2(), None, Some("2020-03-04")),
        ],
        Policy::default(),
    );
    assert_eq!(
        decision.conflicts,
        [Conflict {
            field: ProfileField::JoinedDate,
            existing_value_sha256: sha256_hex(b"2019-01-02"),
            attempted_value_sha256: sha256_hex(b"2020-03-04"),
        }]
    );
    assert_eq!(value(&decision.head.joined_date), Some("2019-01-02"));
    assert_eq!(
        decision.applications,
        [app("joined_date", Outcome::Conflict)]
    );
}

#[test]
fn older_observations_are_retained_and_simultaneous_disagreement_conflicts() {
    let newer = profile(2, t2(), Some(DESCRIPTION), Some("2019-01-02"));
    let older = profile(1, t1(), Some("stale"), Some("2018-01-01"));
    let retained = reduce_all(vec![newer.clone(), older], Policy::default());
    assert_eq!(value(&retained.head.description), Some(DESCRIPTION));
    assert_eq!(
        retained.applications,
        [
            app("description", Outcome::OlderRetained),
            app("joined_date", Outcome::OlderRetained)
        ]
    );

    let rival = profile(3, t2(), Some("rival"), None);
    let conflicted = reduce_all(vec![newer, rival], Policy::default());
    assert_eq!(conflicted.conflicts.len(), 1);
    assert_eq!(conflicted.conflicts[0].field, ProfileField::Description);
    assert_eq!(
        conflicted.applications,
        [app("description", Outcome::Conflict)]
    );
}

#[test]
fn invalid_values_are_retained_without_writes() {
    let invalid = observed(
        1,
        Sample {
            handle: Some("two words".to_owned()),
            country: Some("j".to_owned()),
            joined_date: Some("someday".to_owned()),
            ..sample(t1())
        },
    );
    let decision = reduce(&State::default(), invalid, Policy::default()).expect("reduce");
    assert!(!decision.write_head);
    let fields = ["handle", "country", "joined_date"];
    assert_eq!(
        decision.applications,
        fields.map(|field| app(field, Outcome::InvalidRetained))
    );
}

#[test]
fn profile_permutations_yield_the_same_projection() {
    let handle = observed(
        1,
        Sample {
            handle: Some("@one".to_owned()),
            ..sample(t1())
        },
    );
    let country = observed(
        2,
        Sample {
            country: Some("jp".to_owned()),
            ..sample(t2())
        },
    );
    let forward = reduce_all(vec![handle.clone(), country.clone()], Policy::default());
    let reverse = reduce_all(vec![country, handle], Policy::default());
    assert_eq!(value(&forward.head.handle), value(&reverse.head.handle));
    assert_eq!(value(&forward.head.country), value(&reverse.head.country));
}

#[test]
fn only_youtubejs_profiles_with_a_channel_are_accepted() {
    let mut holodex = profile(1, t1(), Some("retired"), None);
    holodex.provider = Provider::Holodex;
    assert_eq!(
        reduce(&State::default(), holodex, Policy::default()),
        Err(ReduceError::UnsupportedProvider)
    );
    let mut anonymous = profile(1, t1(), None, None);
    anonymous.sample.channel_id = String::new();
    assert_eq!(
        reduce(&State::default(), anonymous, Policy::default()),
        Err(ReduceError::EmptyChannelId)
    );
}

#[test]
fn joined_dates_accept_dates_timestamps_and_unix_seconds() {
    let cases = [
        ("2019-01-02", Some("2019-01-02")),
        (" 2019-01-02T23:30:00-05:00 ", Some("2019-01-03")),
        ("1546387200", Some("2019-01-02")),
        ("2019-1-02", None),
        ("2019-02-30", None),
        ("0", None),
        ("", None),
    ];
    for (raw, expected) in cases {
        assert_eq!(joined_date(raw).as_deref(), expected, "{raw:?}");
    }
}

#[test]
fn clear_needs_two_observations_and_a_stability_window() {
    let enabled = [(2, 1), (3, 60)];
    let disabled = [(1, 60), (2, 0)];
    for (observations, minutes) in enabled {
        let policy = Policy {
            clear_min_observations: observations,
            clear_stability: Duration::from_mins(minutes),
        };
        assert!(policy.clear_enabled(), "{policy:?}");
    }
    for (observations, minutes) in disabled {
        let policy = Policy {
            clear_min_observations: observations,
            clear_stability: Duration::from_mins(minutes),
        };
        assert!(!policy.clear_enabled(), "{policy:?}");
    }
}
