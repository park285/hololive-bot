use std::time::{Duration, SystemTime, UNIX_EPOCH};

use hololive_model::contracts::sourceobservation::{
    ChannelListCoverageV1, Completeness, Continuity, ObservationKind, ShortsListCoverageV1,
    VideoListFiltersV1, VideoPublicationStatus, VideoPublicationV1,
};
use hololive_shared::rfc3339::Timestamp;
use hololive_youtube_canonical::model::{system_time, timestamp};

use super::{AbsenceSlot, Clock, Coverage, Decision, Entity, EntityState, Evidence, State, reduce};

mod coverage;
mod novelty;
mod reduce;
mod shorts;

const CHANNEL: &str = "UC_TEST";

fn at(text: &str) -> SystemTime {
    system_time(text.parse::<Timestamp>().expect("time"))
}

fn hours(count: u64) -> Duration {
    Duration::from_hours(count)
}

fn seeded_state() -> State {
    State {
        channel_id: CHANNEL.to_owned(),
        initialized: true,
        earliest_complete_at: Some(at("2026-08-01T00:00:00Z")),
        ..State::default()
    }
}

fn wide_coverage() -> Coverage {
    Coverage::Videos(ChannelListCoverageV1 {
        channel_id: CHANNEL.to_owned(),
        max_results: 10,
        exhausted: true,
        ..ChannelListCoverageV1::default()
    })
}

fn published_entity(video_id: &str, title: &str, published: SystemTime) -> Entity {
    Entity {
        video_id: video_id.to_owned(),
        channel_id: CHANNEL.to_owned(),
        title: title.to_owned(),
        published_at: Some(published),
        publication: Some(VideoPublicationV1 {
            status: Some(VideoPublicationStatus::Published),
            published_at: timestamp(published),
            scheduled_for: None,
            checked_at: timestamp(published + hours(1)).expect("checked"),
        }),
        ..Entity::default()
    }
}

fn video_a() -> Entity {
    published_entity("vid-a", "Alpha", at("2026-08-05T00:00:00Z"))
}

fn positive_at(id: i64, when: SystemTime, entity: Entity) -> Evidence {
    Evidence {
        kind: ObservationKind::VideoList,
        observation_id: id,
        observation_key: String::new(),
        evidence_sha256: "cd".repeat(32),
        scope_sha256: "ab".repeat(32),
        scheduled_for: when,
        effective_at: when,
        received_at: when,
        completeness: Completeness::Complete,
        continuity: Continuity::Contiguous,
        videos: vec![entity],
        coverage: wide_coverage(),
    }
}

fn empty_at(id: i64, when: SystemTime, completeness: Completeness, coverage: Coverage) -> Evidence {
    Evidence {
        completeness,
        coverage,
        videos: Vec::new(),
        scope_sha256: "ef".repeat(32),
        evidence_sha256: "11".repeat(32),
        ..positive_at(id, when, Entity::default())
    }
}

fn positive_a() -> Evidence {
    positive_at(1, at("2026-08-14T01:00:00Z"), video_a())
}

fn late_positive_a() -> Evidence {
    positive_at(4, at("2026-08-14T04:00:00Z"), video_a())
}

fn mid_positive_a() -> Evidence {
    positive_at(7, at("2026-08-14T01:30:00Z"), video_a())
}

fn complete_negative_b() -> Evidence {
    empty_at(
        2,
        at("2026-08-14T02:00:00Z"),
        Completeness::Complete,
        wide_coverage(),
    )
}

fn complete_negative_c(grace: Duration) -> Evidence {
    let when = at("2026-08-14T03:00:00Z");
    Evidence {
        received_at: when + grace,
        evidence_sha256: "22".repeat(32),
        ..empty_at(3, when, Completeness::Complete, wide_coverage())
    }
}

fn partial_negative() -> Evidence {
    let coverage = Coverage::Videos(ChannelListCoverageV1 {
        channel_id: CHANNEL.to_owned(),
        max_results: 10,
        ..ChannelListCoverageV1::default()
    });
    empty_at(
        5,
        at("2026-08-14T02:00:00Z"),
        Completeness::Partial,
        coverage,
    )
}

fn narrow_negative() -> Evidence {
    let coverage = Coverage::Videos(ChannelListCoverageV1 {
        channel_id: CHANNEL.to_owned(),
        max_results: 10,
        exhausted: true,
        filters: VideoListFiltersV1 {
            published_after: "2026-08-10T00:00:00Z".parse::<Timestamp>().ok(),
            ..VideoListFiltersV1::default()
        },
        ..ChannelListCoverageV1::default()
    });
    empty_at(
        6,
        at("2026-08-14T02:00:00Z"),
        Completeness::Complete,
        coverage,
    )
}

fn shorts_at(id: i64, ids: &[&str]) -> Evidence {
    let minutes = u64::try_from(id).expect("id");
    let when = at("2026-09-21T00:00:00Z") + Duration::from_mins(minutes);
    let videos = ids
        .iter()
        .map(|video_id| Entity {
            video_id: (*video_id).to_owned(),
            channel_id: CHANNEL.to_owned(),
            title: (*video_id).to_owned(),
            is_short: true,
            ..Entity::default()
        })
        .collect();
    Evidence {
        kind: ObservationKind::ShortsList,
        completeness: Completeness::Partial,
        continuity: Continuity::GapUnresolved,
        coverage: Coverage::Shorts(ShortsListCoverageV1 {
            channel_id: CHANNEL.to_owned(),
            max_results: 100,
            ..ShortsListCoverageV1::default()
        }),
        videos,
        ..positive_at(id, when, Entity::default())
    }
}

fn store_slot(slots: &mut Vec<AbsenceSlot>, slot: &AbsenceSlot) {
    match slots
        .iter_mut()
        .find(|stored| stored.scheduled_for == slot.scheduled_for)
    {
        Some(stored) => stored.clone_from(slot),
        None => slots.push(slot.clone()),
    }
}

fn state_from_decision(previous: &State, decision: &Decision) -> State {
    let mut next = previous.clone();
    next.initialized = decision.watermark.initialized;
    next.channel_id.clone_from(&decision.watermark.channel_id);
    next.last_content_id
        .clone_from(&decision.watermark.last_content_id);
    next.earliest_complete_at = decision.earliest_complete_at;
    next.earliest_baseline_at = decision.earliest_baseline_at;
    for clock in &decision.clocks {
        next.videos
            .insert(clock.entity.video_id.clone(), clock.clone());
    }
    if let Some(slot) = &decision.absence_slot {
        store_slot(&mut next.absence_slots, slot);
    }
    next
}

fn step(state: &State, evidence: &Evidence, grace: Duration) -> (Decision, State) {
    let decision = reduce(state.clone(), evidence, grace).expect("reduce");
    let next = state_from_decision(state, &decision);
    let update = super::reduce_observation(state.clone(), evidence, grace).expect("update clocks");
    let mut delta = update.decision;
    let merged = state_from_decision(state, &delta);
    assert_eq!(merged, next);
    delta.clocks = merged.videos.into_values().collect();
    assert_eq!(delta, decision);
    (decision, next)
}

fn state_with_unlisted_videos() -> State {
    let (_, mut state) = step(&seeded_state(), &positive_a(), Duration::ZERO);
    let stored = state.videos["vid-a"].clone();
    for index in 0..512 {
        let mut prior = stored.clone();
        prior.entity.video_id = format!("unlisted-{index}");
        state.videos.insert(prior.entity.video_id.clone(), prior);
    }
    state
}

#[test]
fn partial_updates_only_copy_observed_clocks_and_retain_new_absences() {
    let grace = Duration::ZERO;
    let state = state_with_unlisted_videos();
    let mut partial = mid_positive_a();
    partial.completeness = Completeness::Partial;
    partial.videos.push(video_a());
    let update = super::reduce_observation(state.clone(), &partial, grace).expect("partial");
    assert_eq!(update.previous.len(), 1);
    assert_eq!(update.previous["vid-a"], state.videos["vid-a"]);
    assert_eq!(update.decision.clocks.len(), 1);
    let state = state_from_decision(&state, &update.decision);
    let narrow =
        super::reduce_observation(state.clone(), &narrow_negative(), grace).expect("narrow");
    assert!(narrow.previous.is_empty());
    assert_eq!(narrow.decision.clocks, []);
    assert_new_absences_are_written_once(&state, grace);
}

fn assert_new_absences_are_written_once(state: &State, grace: Duration) {
    let wide = complete_negative_b();
    let update = super::reduce_observation(state.clone(), &wide, grace).expect("negative");
    assert!(update.previous.is_empty());
    assert_eq!(update.decision.clocks.len(), state.videos.len());
    let state = state_from_decision(state, &update.decision);
    let replay = super::reduce_observation(state, &wide, grace).expect("replay");
    assert!(replay.previous.is_empty());
    assert_eq!(replay.decision.clocks, []);
}

fn reduce_all(state: &State, evidence: &[Evidence], grace: Duration) -> Decision {
    let mut current = state.clone();
    let mut last = None;
    for evidence in evidence {
        let (decision, next) = step(&current, evidence, grace);
        current = next;
        last = Some(decision);
    }
    last.expect("evidence")
}

fn clock_of<'a>(decision: &'a Decision, video_id: &str) -> &'a EntityState {
    decision
        .clocks
        .iter()
        .find(|clock| clock.entity.video_id == video_id)
        .expect("clock")
}

fn notified(decision: &Decision) -> Vec<&str> {
    let mut ids: Vec<&str> = decision
        .notifications
        .iter()
        .map(|intent| intent.content_id.as_str())
        .collect();
    ids.sort_unstable();
    ids
}

fn assert_silent(decision: &Decision) {
    assert_eq!(notified(decision), Vec::<&str>::new());
}

fn legacy_state(video_id: &str) -> EntityState {
    EntityState {
        entity: Entity {
            video_id: video_id.to_owned(),
            channel_id: CHANNEL.to_owned(),
            title: video_id.to_owned(),
            ..Entity::default()
        },
        clock: Clock {
            last_positive_effective_at: UNIX_EPOCH,
            last_positive_received_at: UNIX_EPOCH,
            last_negative_effective_at: None,
            missing_since_effective_at: None,
        },
        first_positive_effective_at: UNIX_EPOCH,
        last_positive_value_sha256: String::new(),
        last_positive_scope_sha256: String::new(),
        last_positive_coverage: Coverage::Empty,
        last_negative_received_at: None,
        first_absence_scheduled_for: None,
        second_absence_scheduled_for: None,
        last_absence_observation_id: 0,
        consecutive_absence_slots: 0,
        withdrawn_at: None,
        novelty_pending: false,
    }
}
