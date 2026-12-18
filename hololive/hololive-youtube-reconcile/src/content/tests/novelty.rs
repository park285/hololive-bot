use std::time::{Duration, SystemTime};

use hololive_model::contracts::sourceobservation::{
    ChannelListCoverageV1, Completeness, Continuity, VideoPublicationStatus, VideoPublicationV1,
};
use hololive_model::contracts::youtube::OutboxKind;
use hololive_youtube_canonical::model::timestamp;

use super::super::{Coverage, Decision, Entity, Evidence, State};
use super::{
    CHANNEL, assert_silent, at, empty_at, legacy_state, notified, positive_at, published_entity,
    seeded_state, step, wide_coverage,
};

fn baseline_at() -> SystemTime {
    at("2026-08-14T01:00:00Z")
}

fn later_at() -> SystemTime {
    at("2026-08-14T01:05:00Z")
}

fn latest_at() -> SystemTime {
    at("2026-08-14T01:10:00Z")
}

const fn minutes(count: u64) -> Duration {
    Duration::from_mins(count)
}

fn unanchored() -> State {
    State {
        channel_id: CHANNEL.to_owned(),
        initialized: true,
        ..State::default()
    }
}

fn partial(id: i64, when: SystemTime, videos: Vec<Entity>) -> Evidence {
    Evidence {
        videos,
        completeness: Completeness::Partial,
        continuity: Continuity::GapUnresolved,
        coverage: Coverage::Videos(ChannelListCoverageV1 {
            channel_id: CHANNEL.to_owned(),
            max_results: 10,
            ..ChannelListCoverageV1::default()
        }),
        ..positive_at(id, when, Entity::default())
    }
}

fn unresolved(video_id: &str) -> Entity {
    Entity {
        video_id: video_id.to_owned(),
        channel_id: CHANNEL.to_owned(),
        title: video_id.to_owned(),
        ..Entity::default()
    }
}

fn premiere(video_id: &str, scheduled: SystemTime) -> Entity {
    Entity {
        scheduled_for: Some(scheduled),
        is_premiere: Some(true),
        publication: Some(VideoPublicationV1 {
            status: Some(VideoPublicationStatus::UpcomingPremiere),
            published_at: None,
            scheduled_for: timestamp(scheduled),
            checked_at: timestamp(later_at()).expect("checked"),
        }),
        ..unresolved(video_id)
    }
}

fn go(state: &State, evidence: &Evidence) -> (Decision, State) {
    step(state, evidence, Duration::ZERO)
}

fn pending(state: &State, video_id: &str) -> bool {
    state.videos[video_id].novelty_pending
}

#[test]
fn the_first_partial_list_is_a_silent_baseline() {
    let first = partial(
        1,
        baseline_at(),
        vec![
            published_entity("baseline-new", "B", baseline_at() - minutes(1)),
            unresolved("baseline-unknown"),
        ],
    );
    let (baseline, state) = go(&unanchored(), &first);
    assert_silent(&baseline);
    assert_eq!(
        (baseline.earliest_baseline_at, baseline.earliest_complete_at),
        (Some(baseline_at()), None)
    );
    assert!(!pending(&state, "baseline-unknown"));
    let upload = published_entity("upload", "U", baseline_at() + minutes(2));
    let (next, _) = go(
        &state,
        &partial(2, later_at(), vec![upload, unresolved("baseline-unknown")]),
    );
    assert_eq!(notified(&next), ["upload"]);
    assert_eq!(next.notifications[0].kind, OutboxKind::NewVideo);
    assert_eq!(next.earliest_complete_at, None);
}

#[test]
fn an_empty_partial_sets_no_baseline_but_a_complete_empty_list_does() {
    let (empty, state) = go(&unanchored(), &partial(1, baseline_at(), Vec::new()));
    assert_eq!(empty.earliest_baseline_at, None);
    let (complete, state) = go(
        &state,
        &empty_at(2, baseline_at(), Completeness::Complete, wide_coverage()),
    );
    assert!(complete.earliest_baseline_at.is_some() && complete.earliest_complete_at.is_some());
    let upload = published_entity("upload", "U", baseline_at() + minutes(1));
    let (decision, _) = go(&state, &partial(3, later_at(), vec![upload]));
    assert_eq!(notified(&decision), ["upload"]);
}

#[test]
fn an_old_never_seen_video_resolves_silently() {
    let old = published_entity("old", "O", at("2026-07-01T00:00:00Z"));
    let (decision, state) = go(&seeded_state(), &partial(1, baseline_at(), vec![old]));
    assert_silent(&decision);
    assert!(!pending(&state, "old"));
}

#[test]
fn late_publication_evidence_decides_a_pending_candidate_once() {
    let (_, state) = go(
        &unanchored(),
        &partial(1, baseline_at(), vec![unresolved("known")]),
    );
    let mut future = published_entity("late", "L", latest_at());
    if let Some(publication) = &mut future.publication {
        publication.checked_at = timestamp(later_at()).expect("checked");
    }
    let (waiting, state) = go(&state, &partial(2, later_at(), vec![future]));
    assert_silent(&waiting);
    assert!(pending(&state, "late"));
    let settled = published_entity("late", "L", later_at());
    let (resolved, state) = go(&state, &partial(3, latest_at(), vec![settled.clone()]));
    assert_eq!(notified(&resolved), ["late"]);
    assert!(!pending(&state, "late"));
    let (again, _) = go(&state, &partial(4, latest_at() + minutes(1), vec![settled]));
    assert_silent(&again);
}

#[test]
fn a_pending_candidate_seen_at_an_earlier_baseline_resolves_silently() {
    let (_, state) = go(
        &unanchored(),
        &partial(1, later_at(), vec![unresolved("known")]),
    );
    let (_, state) = go(
        &state,
        &partial(2, latest_at(), vec![unresolved("pending")]),
    );
    assert!(pending(&state, "pending"));
    let resolved = published_entity("pending", "P", latest_at());
    let (older, state) = go(&state, &partial(3, baseline_at(), vec![resolved]));
    assert_silent(&older);
    assert!(!pending(&state, "pending"));
}

#[test]
fn premieres_stay_silent_through_release() {
    let scheduled = latest_at() + Duration::from_hours(1);
    let (_, state) = go(
        &unanchored(),
        &partial(1, baseline_at(), vec![unresolved("known")]),
    );
    let upload = published_entity("upload", "U", baseline_at() + minutes(2));
    let (discovered, state) = go(
        &state,
        &partial(2, later_at(), vec![premiere("premiere", scheduled), upload]),
    );
    assert_eq!(notified(&discovered), ["upload"]);
    assert!(!pending(&state, "premiere"));
    let release = published_entity("premiere", "premiere", scheduled);
    let (released, _) = go(&state, &partial(3, latest_at(), vec![release.clone()]));
    assert_silent(&released);

    let (baseline, state) = go(
        &unanchored(),
        &partial(1, baseline_at(), vec![premiere("premiere", scheduled)]),
    );
    assert_silent(&baseline);
    let (released, _) = go(&state, &partial(2, latest_at(), vec![release]));
    assert_silent(&released);
}

#[test]
fn videos_known_elsewhere_or_already_stored_stay_silent() {
    let (_, mut state) = go(
        &unanchored(),
        &partial(1, baseline_at(), vec![unresolved("known")]),
    );
    state.known_elsewhere.insert("short-id".to_owned());
    state
        .videos
        .insert("legacy".to_owned(), legacy_state("legacy"));
    let evidence = partial(
        2,
        later_at(),
        vec![
            published_entity("short-id", "S", later_at()),
            published_entity("legacy", "legacy", later_at()),
        ],
    );
    let (decision, next) = go(&state, &evidence);
    assert_silent(&decision);
    assert!(!pending(&next, "short-id") && !pending(&next, "legacy"));
}

#[test]
fn a_list_item_without_publication_evidence_waits() {
    let legacy = Entity {
        published_at: Some(later_at()),
        title: "L".to_owned(),
        ..unresolved("legacy-payload")
    };
    let (decision, state) = go(&seeded_state(), &partial(1, later_at(), vec![legacy]));
    assert_silent(&decision);
    assert!(pending(&state, "legacy-payload"));
}

#[test]
fn an_equal_time_replay_is_silent() {
    let (_, state) = go(
        &unanchored(),
        &partial(1, baseline_at(), vec![unresolved("known")]),
    );
    let upload = partial(
        2,
        later_at(),
        vec![published_entity("upload", "U", later_at())],
    );
    let (first, state) = go(&state, &upload);
    assert_eq!(notified(&first), ["upload"]);
    let (replay, _) = go(&state, &upload);
    assert_silent(&replay);
}
