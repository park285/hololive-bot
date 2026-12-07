use std::time::{Duration, SystemTime};

use hololive_shared::contracts::sourceobservation::{Provider, sha256_hex};

use super::{
    Canonical, Conflict, Decision, Evidence, PhotoKind, Policy, ReduceError, Sample, State,
    Variant, reduce,
};
use crate::youtube::model::system_time;
use crate::youtube::reconcile::{Application, EntityKind, Outcome};

const URL: &str = "https://img.test/a.jpg";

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

fn enabled() -> Policy {
    Policy {
        change_min_observations: 2,
        change_stability: Duration::from_hours(1),
    }
}

fn variant(kind: PhotoKind, url: &str, media: &str) -> Variant {
    Variant {
        kind,
        url: url.to_owned(),
        width: 88,
        height: 88,
        stable_media_id: media.to_owned(),
        content_fingerprint: String::new(),
    }
}

fn avatar(media: &str) -> Variant {
    variant(PhotoKind::Avatar, URL, media)
}

fn photo(id: i64, at: SystemTime, variants: Vec<Variant>) -> Evidence {
    Evidence {
        observation_id: id,
        provider: Provider::YouTubeJs,
        sample: Sample {
            channel_id: "UC_TEST".to_owned(),
            provider: Provider::YouTubeJs,
            variants,
            complete: true,
            observation_id: 0,
            scheduled_for: at,
            effective_at: at,
            received_at: at,
        },
    }
}

fn reduce_all(evidence: Vec<Evidence>, policy: Policy) -> Decision {
    let mut state = State::default();
    let mut last = None;
    for evidence in evidence {
        let decision = reduce(&state, evidence, policy).expect("reduce");
        state.head = decision.head.clone();
        last = Some(decision);
    }
    last.expect("evidence")
}

fn settled() -> Vec<Evidence> {
    vec![
        photo(1, t1(), vec![avatar("media-1")]),
        photo(11, t1() + Duration::from_hours(2), vec![avatar("media-1")]),
    ]
}

fn canonical(decision: &Decision, kind: PhotoKind) -> &Canonical {
    &decision.head.kinds[&kind]
}

fn app(kind: &str, outcome: Outcome) -> Application {
    Application::new(EntityKind::ChannelPhoto, format!("UC_TEST/{kind}"), outcome)
}

#[test]
fn a_stable_identity_becomes_canonical_once_it_is_seen_twice_over_the_window() {
    let decision = reduce_all(settled(), enabled());
    let avatar = canonical(&decision, PhotoKind::Avatar);
    assert_eq!(
        (avatar.identity.as_str(), avatar.url.as_str()),
        ("id:media-1", URL)
    );
    assert_eq!(avatar.effective_at, Some(t1() + Duration::from_hours(2)));
    assert_eq!(avatar.candidate_slots, 0);
    assert_eq!(
        decision.write_product.keys().collect::<Vec<_>>(),
        [&PhotoKind::Avatar]
    );
    assert_eq!(decision.applications, [app("avatar", Outcome::Applied)]);
}

#[test]
fn the_same_identity_at_a_new_url_changes_nothing() {
    let mut evidence = settled();
    let mut larger = variant(PhotoKind::Avatar, "https://img.test/a.jpg?s=800", "media-1");
    larger.width = 800;
    evidence.push(photo(2, t2(), vec![larger]));
    let decision = reduce_all(evidence, enabled());
    assert_eq!(decision.write_product.len(), 0);
    assert_eq!(
        decision.applications,
        [app("avatar", Outcome::CanonicalUnchanged)]
    );
    assert_eq!(canonical(&decision, PhotoKind::Avatar).url, URL);
}

#[test]
fn photos_without_identity_never_change_canonical_or_record_anything() {
    let decision = reduce_all(vec![photo(1, t1(), vec![avatar("")])], enabled());
    assert_eq!(
        canonical(&decision, PhotoKind::Avatar),
        &Canonical::default()
    );
    assert_eq!(decision.applications, []);
    assert_eq!(avatar("").identity(), None);
}

#[test]
fn a_different_identity_needs_the_stability_threshold() {
    let next = photo(2, t2(), vec![avatar("media-2")]);
    let disabled = reduce_all([settled(), vec![next.clone()]].concat(), Policy::default());
    assert_eq!(canonical(&disabled, PhotoKind::Avatar).identity, "");
    assert_eq!(
        disabled.applications,
        [app("avatar", Outcome::ChangeDisabled)]
    );

    let pending = reduce_all([settled(), vec![next.clone()]].concat(), enabled());
    assert_eq!(
        canonical(&pending, PhotoKind::Avatar).identity,
        "id:media-1"
    );
    assert_eq!(
        canonical(&pending, PhotoKind::Avatar).candidate_identity,
        "id:media-2"
    );
    assert_eq!(
        pending.applications,
        [app("avatar", Outcome::ChangePending)]
    );

    let later = photo(3, t2() + Duration::from_hours(2), vec![avatar("media-2")]);
    let changed = reduce_all([settled(), vec![next, later]].concat(), enabled());
    assert_eq!(
        canonical(&changed, PhotoKind::Avatar).identity,
        "id:media-2"
    );
}

#[test]
fn replaying_the_same_slot_neither_counts_nor_records() {
    let next = photo(2, t2(), vec![avatar("media-2")]);
    let decision = reduce_all([settled(), vec![next.clone(), next]].concat(), enabled());
    assert_eq!(canonical(&decision, PhotoKind::Avatar).candidate_slots, 1);
    assert_eq!(decision.applications, []);
}

#[test]
fn an_incomplete_sample_stays_pending() {
    let mut partial = photo(2, t2(), vec![avatar("media-2")]);
    partial.sample.complete = false;
    let decision = reduce_all([settled(), vec![partial]].concat(), enabled());
    assert_eq!(canonical(&decision, PhotoKind::Avatar).candidate_slots, 0);
    assert_eq!(
        decision.applications,
        [app("avatar", Outcome::ChangePending)]
    );
}

#[test]
fn disagreeing_variants_in_one_sample_are_a_conflict() {
    let decision = reduce_all(
        vec![photo(1, t1(), vec![avatar("media-1"), avatar("media-2")])],
        enabled(),
    );
    assert_eq!(
        decision.conflicts,
        [Conflict {
            field: PhotoKind::Avatar,
            existing_value_sha256: sha256_hex(b"id:media-1"),
            attempted_value_sha256: sha256_hex(b"id:media-2"),
        }]
    );
    assert_eq!(decision.applications, [app("avatar", Outcome::Conflict)]);
}

#[test]
fn older_samples_are_retained_and_simultaneous_disagreement_conflicts() {
    let older = photo(0, t1() - Duration::from_hours(1), vec![avatar("media-2")]);
    let retained = reduce_all([settled(), vec![older]].concat(), enabled());
    assert_eq!(
        retained.applications,
        [app("avatar", Outcome::OlderRetained)]
    );

    let rival = photo(12, t1() + Duration::from_hours(2), vec![avatar("media-2")]);
    let conflicted = reduce_all([settled(), vec![rival]].concat(), enabled());
    assert_eq!(conflicted.conflicts.len(), 1);
    assert_eq!(conflicted.applications, [app("avatar", Outcome::Conflict)]);
}

#[test]
fn the_largest_variant_of_one_identity_is_chosen() {
    let mut large = variant(PhotoKind::Avatar, "https://img.test/a.jpg?s=800", "media-1");
    large.width = 800;
    large.height = 800;
    let samples = vec![
        photo(1, t1(), vec![avatar("media-1"), large.clone()]),
        photo(
            2,
            t1() + Duration::from_hours(2),
            vec![large, avatar("media-1")],
        ),
    ];
    let decision = reduce_all(samples, enabled());
    let avatar = canonical(&decision, PhotoKind::Avatar);
    assert_eq!(
        (avatar.url.as_str(), avatar.width),
        ("https://img.test/a.jpg?s=800", 800)
    );
}

#[test]
fn photo_permutations_yield_the_same_projection() {
    let avatar = variant(
        PhotoKind::Avatar,
        "https://img.test/a.jpg?keep=1",
        "media-1",
    );
    let mut banner = variant(PhotoKind::Banner, "https://img.test/b.jpg?keep=1", "");
    banner.content_fingerprint = "ab".repeat(32);
    let a = [
        photo(1, t1(), vec![avatar.clone()]),
        photo(3, t1() + Duration::from_hours(2), vec![avatar]),
    ];
    let mut b = [
        photo(2, t2(), vec![banner.clone()]),
        photo(4, t2() + Duration::from_hours(2), vec![banner]),
    ];
    for evidence in &mut b {
        evidence.provider = Provider::Holodex;
    }
    let forward = reduce_all([a.clone(), b.clone()].concat(), enabled());
    let reverse = reduce_all([b, a].concat(), enabled());
    for kind in PhotoKind::ALL {
        assert_eq!(
            canonical(&forward, kind).identity,
            canonical(&reverse, kind).identity
        );
    }
    assert!(
        canonical(&forward, PhotoKind::Avatar)
            .url
            .contains("keep=1")
    );
    assert_eq!(
        canonical(&forward, PhotoKind::Banner).identity,
        format!("fp:{}", "ab".repeat(32))
    );
}

#[test]
fn invalid_samples_are_rejected() {
    let insecure = photo(
        1,
        t1(),
        vec![variant(
            PhotoKind::Avatar,
            "http://img.test/a.jpg",
            "media-1",
        )],
    );
    assert_eq!(
        reduce(&State::default(), insecure, enabled()),
        Err(ReduceError::InsecureUrl)
    );
    let userinfo = photo(
        1,
        t1(),
        vec![variant(
            PhotoKind::Avatar,
            "https://user@img.test/a.jpg",
            "m",
        )],
    );
    assert_eq!(
        reduce(&State::default(), userinfo, enabled()),
        Err(ReduceError::InsecureUrl)
    );
    let mut anonymous = photo(1, t1(), vec![avatar("media-1")]);
    anonymous.sample.channel_id = String::new();
    assert_eq!(
        reduce(&State::default(), anonymous, enabled()),
        Err(ReduceError::EmptyChannelId)
    );
}

#[test]
fn photo_kinds_keep_their_persisted_labels() {
    assert_eq!(PhotoKind::ALL.map(PhotoKind::label), ["avatar", "banner"]);
    assert_eq!(PhotoKind::parse("banner"), Some(PhotoKind::Banner));
    assert_eq!(PhotoKind::parse("cover"), None);
}
