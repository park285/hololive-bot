use std::time::Duration;

use hololive_shared::contracts::sourceobservation::{Completeness, Continuity};

use super::super::{Coverage, Decision, Evidence, State, reduce};
use super::{CHANNEL, assert_silent, notified, reduce_all, shorts_at, state_from_decision, step};

fn fresh() -> State {
    State {
        channel_id: CHANNEL.to_owned(),
        ..State::default()
    }
}

fn run(state: &State, evidence: &[Evidence]) -> Decision {
    reduce_all(state, evidence, Duration::ZERO)
}

#[test]
fn a_partial_window_initializes_without_claiming_complete_coverage() {
    let baseline = shorts_at(1, &["known"]);
    let first = run(&fresh(), std::slice::from_ref(&baseline));
    assert_silent(&first);
    assert!(first.watermark.initialized);
    assert_eq!(first.earliest_complete_at, None);
    let next = run(&fresh(), &[baseline, shorts_at(2, &["known", "new"])]);
    assert_eq!(notified(&next), ["short:new"]);
    assert_eq!(next.tracking.len(), 1);
}

#[test]
fn previously_stored_shorts_stay_silent() {
    let ids: Vec<String> = (0..49).map(|index| format!("old-{index}")).collect();
    let mut refs: Vec<&str> = ids.iter().map(String::as_str).collect();
    let baseline = shorts_at(1, &refs);
    let first = run(&fresh(), std::slice::from_ref(&baseline));
    let seeded = state_from_decision(&fresh(), &first);
    assert_eq!(seeded.earliest_complete_at, None);
    let unchanged = run(&seeded, &[baseline, shorts_at(2, &refs)]);
    assert_silent(&unchanged);
    refs.push("new");
    assert_eq!(
        notified(&run(&seeded, &[shorts_at(2, &refs)])),
        ["short:new"]
    );
}

#[test]
fn a_short_without_a_canonical_id_fails_the_reduction() {
    let baseline = run(&fresh(), &[shorts_at(1, &["known"])]);
    let seeded = state_from_decision(&fresh(), &baseline);
    let reduced = reduce(
        seeded,
        &shorts_at(2, &["known", "community:bad"]),
        Duration::ZERO,
    );
    let notified_ids = reduced.as_ref().map(notified);
    assert!(reduced.is_err(), "{notified_ids:?}");
}

#[test]
fn an_empty_partial_window_does_not_initialize() {
    let first = run(&fresh(), &[shorts_at(1, &[])]);
    assert!(!first.watermark.initialized);
    let next = run(&fresh(), &[shorts_at(1, &[]), shorts_at(2, &["known"])]);
    assert_silent(&next);
}

#[test]
fn a_complete_empty_baseline_allows_the_first_short() {
    let mut baseline = shorts_at(1, &[]);
    baseline.completeness = Completeness::Complete;
    baseline.continuity = Continuity::Contiguous;
    if let Coverage::Shorts(shorts) = &mut baseline.coverage {
        shorts.exhausted = true;
    }
    let decision = run(&fresh(), &[baseline, shorts_at(2, &["new"])]);
    assert_eq!(notified(&decision), ["short:new"]);
}

#[test]
fn reordering_metadata_changes_and_replays_do_not_rearm() {
    let novel = shorts_at(2, &["known-b", "new", "known-a"]);
    let mut updated = shorts_at(3, &["new", "known-a", "known-b"]);
    updated.videos[0].title = "Changed title".to_owned();
    let decision = run(
        &fresh(),
        &[
            shorts_at(1, &["known-a", "known-b"]),
            novel.clone(),
            updated,
            novel,
        ],
    );
    assert_silent(&decision);
    assert_eq!(decision.earliest_complete_at, None);
}

fn orders(items: &[Evidence]) -> Vec<Vec<Evidence>> {
    let count = items.len();
    let mut result = Vec::new();
    for first in 0..count {
        for second in (0..count).filter(|index| *index != first) {
            let third = (0..count)
                .find(|index| *index != first && *index != second)
                .expect("third");
            result.push(vec![
                items[first].clone(),
                items[second].clone(),
                items[third].clone(),
            ]);
        }
    }
    result
}

#[test]
fn an_initialized_window_notifies_each_new_short_once_in_any_order() {
    let baseline = shorts_at(1, &["known"]);
    let (_, seeded) = step(&fresh(), &baseline, Duration::ZERO);
    let evidence = [
        shorts_at(2, &["new-a", "known"]),
        shorts_at(3, &["new-b", "new-a"]),
        shorts_at(4, &["known", "new-b"]),
    ];
    for order in orders(&evidence) {
        let mut state = seeded.clone();
        let mut emitted = Vec::new();
        for evidence in &order {
            let (decision, next) = step(&state, evidence, Duration::ZERO);
            emitted.extend(
                decision
                    .notifications
                    .into_iter()
                    .map(|intent| intent.content_id),
            );
            state = next;
        }
        emitted.sort();
        assert_eq!(emitted, ["short:new-a", "short:new-b"]);
    }
}
