use std::time::Duration;

use super::super::{Decision, Evidence, State};
use super::{
    at, clock_of, complete_negative_b, complete_negative_c, late_positive_a, mid_positive_a,
    narrow_negative, notified, partial_negative, positive_a, positive_at, reduce_all, seeded_state,
    video_a,
};
use crate::youtube::model::WatermarkType;
use crate::youtube::reconcile::{EntityKind, Outcome};

#[derive(Debug, PartialEq, Eq)]
struct Presence {
    missing: bool,
    withdrawn: bool,
    slots: i32,
}

fn presence(decision: &Decision) -> Presence {
    let clock = clock_of(decision, "vid-a");
    Presence {
        missing: clock.clock.missing_since_effective_at.is_some(),
        withdrawn: clock.withdrawn_at.is_some(),
        slots: clock.consecutive_absence_slots,
    }
}

const fn present(missing: bool, slots: i32) -> Presence {
    Presence {
        missing,
        withdrawn: false,
        slots,
    }
}

fn run(evidence: &[Evidence]) -> Decision {
    reduce_all(&seeded_state(), evidence, Duration::ZERO)
}

fn check_presence(evidence: &[Evidence], expected: &Presence, notifications: &[&str]) {
    let decision = run(evidence);
    assert_eq!(presence(&decision), *expected);
    assert_eq!(notified(&decision), notifications);
}

#[test]
fn positive_and_negative_orderings_settle_presence_and_notifications() {
    check_presence(
        &[positive_a(), complete_negative_b()],
        &present(true, 1),
        &[],
    );
    check_presence(
        &[complete_negative_b(), positive_a()],
        &present(true, 1),
        &["vid-a"],
    );
    check_presence(
        &[partial_negative(), positive_a()],
        &present(false, 0),
        &["vid-a"],
    );
    check_presence(
        &[complete_negative_b(), late_positive_a()],
        &present(false, 0),
        &["vid-a"],
    );
    check_presence(&[positive_a(), narrow_negative()], &present(false, 0), &[]);
}

#[test]
fn replayed_and_interleaved_evidence_keeps_the_first_absence() {
    let absent = present(true, 1);
    check_presence(
        &[positive_a(), complete_negative_b(), positive_a()],
        &absent,
        &[],
    );
    check_presence(
        &[positive_a(), complete_negative_b(), mid_positive_a()],
        &absent,
        &[],
    );
    check_presence(
        &[positive_a(), complete_negative_b(), complete_negative_b()],
        &absent,
        &[],
    );
    check_presence(
        &[positive_a(), complete_negative_b(), late_positive_a()],
        &present(false, 0),
        &[],
    );
}

#[test]
fn two_distinct_negatives_after_the_grace_period_withdraw_the_video() {
    let grace = Duration::from_hours(1);
    let evidence = [
        positive_a(),
        complete_negative_b(),
        complete_negative_c(grace),
    ];
    let decision = reduce_all(&seeded_state(), &evidence, grace);
    let expected = Presence {
        missing: true,
        withdrawn: true,
        slots: 2,
    };
    assert_eq!(presence(&decision), expected);
}

fn permutations(items: &[Evidence]) -> Vec<Vec<Evidence>> {
    if items.is_empty() {
        return vec![Vec::new()];
    }
    let mut result = Vec::new();
    for index in 0..items.len() {
        let mut rest = items.to_vec();
        let head = rest.remove(index);
        for mut tail in permutations(&rest) {
            tail.insert(0, head.clone());
            result.push(tail);
        }
    }
    result
}

fn snapshot(decision: &Decision) -> Vec<String> {
    decision
        .clocks
        .iter()
        .map(|clock| {
            format!(
                "{}|{}|missing={}|withdrawn={}|slots={}",
                clock.entity.video_id,
                clock.entity.title,
                clock.clock.missing_since_effective_at.is_some(),
                clock.withdrawn_at.is_some(),
                clock.consecutive_absence_slots
            )
        })
        .collect()
}

fn assert_permutations_converge(evidence: &[Evidence], grace: Duration) {
    let orders = permutations(evidence);
    let expected = snapshot(&reduce_all(&seeded_state(), &orders[0], grace));
    for order in &orders {
        let ids: Vec<i64> = order
            .iter()
            .map(|evidence| evidence.observation_id)
            .collect();
        assert_eq!(
            snapshot(&reduce_all(&seeded_state(), order, grace)),
            expected,
            "{ids:?}"
        );
    }
}

#[test]
fn every_evidence_order_converges_on_the_same_clocks() {
    let cases = [
        vec![positive_a(), complete_negative_b()],
        vec![partial_negative(), positive_a()],
        vec![complete_negative_b(), late_positive_a()],
        vec![positive_a(), narrow_negative()],
        vec![
            positive_a(),
            complete_negative_b(),
            complete_negative_c(Duration::ZERO),
        ],
        vec![positive_a(), complete_negative_b(), complete_negative_b()],
    ];
    for evidence in &cases {
        assert_permutations_converge(evidence, Duration::ZERO);
    }
    let grace = Duration::from_hours(1);
    assert_permutations_converge(
        &[
            positive_a(),
            complete_negative_b(),
            complete_negative_c(grace),
        ],
        grace,
    );
}

fn video_outcomes(decision: &Decision) -> Vec<Outcome> {
    decision
        .applications
        .iter()
        .filter(|application| application.kind == EntityKind::Video)
        .map(|application| application.outcome)
        .collect()
}

#[test]
fn video_applications_are_recorded_only_on_state_changes() {
    let mut renamed = video_a();
    renamed.title = "Renamed".to_owned();
    let mut replay = positive_a();
    replay.observation_id = 9;
    let renamed_at = positive_at(4, at("2026-08-14T04:00:00Z"), renamed);
    let applied: &[Outcome] = &[Outcome::Applied];
    assert_eq!(video_outcomes(&run(&[positive_a()])), applied);
    assert_eq!(video_outcomes(&run(&[positive_a(), late_positive_a()])), []);
    assert_eq!(video_outcomes(&run(&[positive_a(), replay])), []);
    assert_eq!(video_outcomes(&run(&[positive_a(), renamed_at])), applied);
    let cleared = run(&[positive_a(), complete_negative_b(), late_positive_a()]);
    assert_eq!(video_outcomes(&cleared), applied);
}

#[test]
fn older_and_conflicting_positives_are_kept_out_of_the_canonical_state() {
    let older = run(&[late_positive_a(), positive_a()]);
    assert_eq!(video_outcomes(&older), [Outcome::OlderPositiveRetained]);
    assert_eq!(
        clock_of(&older, "vid-a").first_positive_effective_at,
        at("2026-08-14T01:00:00Z")
    );

    let mut rival = video_a();
    rival.title = "Rival".to_owned();
    let conflicted = run(&[
        positive_a(),
        positive_at(8, at("2026-08-14T01:00:00Z"), rival),
    ]);
    assert_eq!(video_outcomes(&conflicted), [Outcome::ConflictKeep]);
    assert_eq!(conflicted.conflicts.len(), 1);
    assert_eq!(clock_of(&conflicted, "vid-a").entity.title, "Alpha");

    let replayed = run(&[
        positive_a(),
        complete_negative_b(),
        late_positive_a(),
        late_positive_a(),
    ]);
    assert_eq!(video_outcomes(&replayed), []);
}

#[test]
fn a_changed_newer_positive_is_a_field_update_and_the_head_is_applied_first() {
    let mut renamed = video_a();
    renamed.title = "Renamed".to_owned();
    let decision = run(&[
        positive_a(),
        positive_at(4, at("2026-08-14T04:00:00Z"), renamed.clone()),
    ]);
    assert_eq!(decision.field_updates, [renamed]);
    assert_eq!(
        decision.applications[0].kind,
        EntityKind::ContentChannelHead
    );
    assert_eq!(decision.applications[0].key, "UC_TEST");
    assert_eq!(decision.watermark.kind, WatermarkType::Video);
    assert_eq!(decision.watermark.last_content_id, "vid-a");
}

#[test]
fn a_scoped_negative_returns_its_absence_slot() {
    let decision = run(&[positive_a(), complete_negative_b()]);
    let slot = decision.absence_slot.expect("slot");
    assert_eq!(
        (slot.observation_id, slot.scheduled_for),
        (2, at("2026-08-14T02:00:00Z"))
    );
    assert_eq!(
        reduce_all(&State::default(), &[partial_negative()], Duration::ZERO).absence_slot,
        None
    );
}
