use crate::projection::model::TargetReason;
use crate::projection::model::TargetSpec;
use std::time::{Duration, SystemTime};

use hololive_db::postgres::Statement;
use hololive_model::contracts::sourceobservation::ObservationKind;

use super::super::{MIN_VALIDITY, Refreshed, Refresher};
use super::support::{
    Fixture, Static, capacity_targets, chain, deadline, must_refresh, only, projection_now,
    wall_now,
};

const HOUR: Duration = Duration::from_hours(1);
const SECOND: Duration = Duration::from_secs(1);

struct Step {
    validity: Duration,
    offset: Duration,
    refreshed: Duration,
    expiration: Duration,
}

const fn step(
    validity: Duration,
    offset: Duration,
    refreshed: Duration,
    expiration: Duration,
) -> Step {
    Step {
        validity,
        offset,
        refreshed,
        expiration,
    }
}

fn heartbeat_steps() -> [Step; 8] {
    let s = |n| Duration::from_secs(n);
    [
        step(MIN_VALIDITY, s(1), s(1), s(6)),
        step(HOUR, s(1), s(1), HOUR + s(1)),
        step(MIN_VALIDITY, s(1), s(1), s(6)),
        step(HOUR, s(2), s(2), HOUR + s(2)),
        step(HOUR, s(1), s(2), HOUR + s(2)),
        step(MIN_VALIDITY, s(1), s(2), HOUR + s(2)),
        step(HOUR, s(3) + Duration::from_nanos(900), s(3), HOUR + s(3)),
        step(MIN_VALIDITY, s(3) + Duration::from_nanos(100), s(3), s(8)),
    ]
}

struct Restarts {
    f: Fixture,
    input: Static,
    first: Refreshed,
    base: SystemTime,
}

impl Restarts {
    async fn check(&self, index: usize, step: &Step) {
        let f = &self.f;
        let generation = self.first.generation;
        let got = must_refresh(
            &mut f.refresher(step.validity),
            &self.input,
            self.base + step.offset,
        )
        .await;
        assert_eq!(
            (got.changed, got.generation, &got.sha256),
            (false, generation, &self.first.sha256),
            "step {index}"
        );
        let header = (
            f.eligibility(generation).await,
            f.refreshed_at(generation).await,
            f.valid_until(generation).await,
        );
        let expected = (
            1,
            Some(self.base + step.refreshed),
            self.base + step.expiration,
        );
        assert_eq!(header, expected, "step {index}");
        self.check_membership(index, step).await;
    }

    async fn check_membership(&self, index: usize, step: &Step) {
        let Some(spec) = self.input.targets.first() else {
            return;
        };
        let kinds = [spec.kind.as_str()];
        let valid = self
            .f
            .membership_valid((&kinds, true, &spec.subject_key, 1), self.first.generation)
            .await;
        assert_eq!(valid, step.expiration > HOUR, "step {index}");
    }
}

#[tokio::test]
async fn heartbeat_applies_validity_changes_across_restarts() {
    for count in [0, 1] {
        let f = Fixture::new().await;
        let base = wall_now() - Duration::from_secs(30);
        let (targets, reasons) = capacity_targets(count);
        let input = Static::new(&targets, &reasons);
        let first = must_refresh(&mut f.refresher(HOUR), &input, base).await;
        assert_eq!(f.refreshed_at(first.generation).await, Some(base));
        let restarts = Restarts {
            f,
            input,
            first,
            base,
        };
        for (index, step) in heartbeat_steps().iter().enumerate() {
            let before = restarts.f.tuples().await;
            restarts.check(index, step).await;
            assert_eq!(
                restarts.f.changed_since(&before).await,
                only(&[("header", 1)]),
                "step {index}"
            );
        }
    }
}

#[tokio::test]
async fn heartbeat_establishes_unknown_validity_clock() {
    const CLEAR: Statement = Statement::asset(
        "UPDATE youtube_collection_projection_generations SET validity_refreshed_at = NULL WHERE generation = $1",
    );
    let f = Fixture::new().await;
    let base = projection_now();
    let (targets, reasons) = capacity_targets(1);
    let input = Static::new(&targets, &reasons);
    let first = must_refresh(&mut f.refresher(HOUR), &input, base).await;
    f.exec(&CLEAR, &[&first.generation]).await;
    let got = must_refresh(&mut f.refresher(MIN_VALIDITY), &input, base + SECOND).await;
    assert_eq!(got.generation, first.generation);
    assert_eq!(f.refreshed_at(first.generation).await, Some(base + SECOND));
    assert_eq!(
        f.valid_until(first.generation).await,
        base + SECOND + MIN_VALIDITY
    );
}

struct Header<'a> {
    f: &'a Fixture,
    refresher: Refresher,
    base: SystemTime,
    generation: i64,
}

impl Header<'_> {
    async fn beat(
        &mut self,
        minutes: u64,
        targets: &[TargetSpec],
        reasons: &[TargetReason],
    ) -> Refreshed {
        let now = self.base + Duration::from_mins(minutes);
        must_refresh(&mut self.refresher, &Static::new(targets, reasons), now).await
    }

    async fn expect(
        &self,
        version: i64,
        changed: &[(&str, usize)],
        before: &super::support::Tuples,
    ) {
        assert_eq!(self.f.eligibility(self.generation).await, version);
        assert_eq!(self.f.changed_since(before).await, only(changed));
    }
}

type Input<'a> = (&'a [TargetSpec], &'a [TargetReason]);
type Expectation<'a> = (i64, &'a [(&'a str, usize)]);

impl Header<'_> {
    async fn beat_expect(
        &mut self,
        minutes: u64,
        input: Input<'_>,
        expected: Expectation<'_>,
    ) -> Refreshed {
        let before = self.f.tuples().await;
        let beat = self.beat(minutes, input.0, input.1).await;
        assert_eq!(beat.generation, self.generation);
        self.expect(expected.0, expected.1, &before).await;
        beat
    }
}

async fn unchanged_heartbeats_write_only_the_header(h: &mut Header<'_>, input: Input<'_>) {
    let beat = h.beat_expect(1, input, (1, &[("header", 1)])).await;
    let extended = h.f.valid_until(h.generation).await;
    let reordered = h.base + Duration::from_secs(30);
    must_refresh(&mut h.refresher, &Static::new(input.0, input.1), reordered).await;
    let kept = h.f.valid_until(h.generation).await;
    let expected = h.base + Duration::from_mins(61);
    assert_eq!((beat.changed, extended, kept), (false, expected, expected));
}

async fn eligibility_changes_version_only_changed_rows(
    h: &mut Header<'_>,
    targets: &mut [TargetSpec],
    reasons: &[TargetReason],
) {
    let initial = h.f.membership(h.generation, &targets[0]).await;
    targets[0].not_before = Some(h.base + Duration::from_mins(3));
    targets[1].not_before = Some(h.base + Duration::from_mins(4));
    h.beat_expect(2, (targets, reasons), (2, &[("header", 1), ("target", 2)]))
        .await;
    let member = h.f.membership(h.generation, &targets[0]).await;
    assert_eq!(
        (member.member_since, member.created_at),
        (initial.member_since, initial.created_at)
    );
    h.beat_expect(3, (targets, reasons), (2, &[("header", 1)]))
        .await;
}

async fn eligibility_cleared_bumps_version(
    h: &mut Header<'_>,
    targets: &mut [TargetSpec],
    reasons: &[TargetReason],
) {
    targets[0].not_before = None;
    h.beat(4, targets, reasons).await;
    let observed = (
        h.f.eligibility(h.generation).await,
        h.f.membership(h.generation, &targets[0]).await.not_before,
    );
    assert_eq!(observed, (3, None));
}

async fn reason_only_keeps_eligibility(
    h: &mut Header<'_>,
    targets: &[TargetSpec],
    reasons: &mut [TargetReason],
) {
    reasons[0].reason_key = "different-reason".to_owned();
    let reason_only = h.beat(5, targets, reasons).await;
    let version = h.f.eligibility(h.generation).await;
    assert_eq!(
        (reason_only.changed, reason_only.generation, version),
        (false, h.generation, 3)
    );
}

async fn structural_change_rotates(
    h: &mut Header<'_>,
    targets: &mut [TargetSpec],
    reasons: &[TargetReason],
) {
    targets[0].priority += 1;
    let structural = h.beat(6, targets, reasons).await;
    let version = h.f.eligibility(structural.generation).await;
    let refreshed = h.f.refreshed_at(structural.generation).await;
    let expected = (true, 1, Some(h.base + Duration::from_mins(6)));
    assert_eq!((structural.changed, version, refreshed), expected);
}

#[tokio::test]
async fn heartbeat_writes_only_header_and_versions_changed_eligibility() {
    let f = Fixture::new().await;
    let base = wall_now();
    let (mut targets, mut reasons) = capacity_targets(3);
    let first = must_refresh(
        &mut f.refresher(HOUR),
        &Static::new(&targets, &reasons),
        base,
    )
    .await;
    assert_eq!(f.eligibility(first.generation).await, 1);
    let mut h = Header {
        f: &f,
        refresher: f.refresher(HOUR),
        base,
        generation: first.generation,
    };
    unchanged_heartbeats_write_only_the_header(&mut h, (&targets, &reasons)).await;
    eligibility_changes_version_only_changed_rows(&mut h, &mut targets, &reasons).await;
    eligibility_cleared_bumps_version(&mut h, &mut targets, &reasons).await;
    reason_only_keeps_eligibility(&mut h, &targets, &mut reasons).await;
    structural_change_rotates(&mut h, &mut targets, &reasons).await;
}

#[tokio::test]
async fn failed_refresh_never_renews_header_or_eligibility() {
    let f = Fixture::new().await;
    let base = wall_now();
    let (mut targets, mut reasons) = capacity_targets(1);
    let mut refresher = f.refresher(HOUR);
    let first = must_refresh(&mut refresher, &Static::new(&targets, &reasons), base).await;
    let before = f.tuples().await;
    let invalid = Static::new(
        &[super::support::target(
            "invalid",
            ObservationKind::CommunityPage,
            0,
            Duration::ZERO,
        )],
        &[],
    );
    for failed in [Static::failing("input unavailable"), invalid] {
        refresher
            .refresh(&failed, base + Duration::from_mins(1), deadline())
            .await
            .expect_err("failed");
        assert_eq!(f.tuples().await, before);
    }
    f.batch("CREATE FUNCTION reject_projection_reason_test() RETURNS trigger LANGUAGE plpgsql AS $$
             BEGIN RAISE EXCEPTION 'injected reason write failure'; END; $$;
             CREATE TRIGGER reject_projection_reason_test BEFORE INSERT ON youtube_collection_target_reasons
             FOR EACH ROW EXECUTE FUNCTION reject_projection_reason_test();")
        .await;
    targets[0].not_before = Some(base + Duration::from_mins(3));
    reasons[0].reason_key = "replacement".to_owned();
    let error = f
        .refresher(MIN_VALIDITY)
        .refresh(
            &Static::new(&targets, &reasons),
            base + Duration::from_mins(2),
            deadline(),
        )
        .await
        .expect_err("trigger failure");
    assert!(
        chain(&error).contains("injected reason write failure"),
        "{}",
        chain(&error)
    );
    assert_eq!(f.tuples().await, before);
    assert_eq!(f.eligibility(first.generation).await, 1);
    assert_eq!(f.valid_until(first.generation).await, base + HOUR);
    assert_eq!(f.refreshed_at(first.generation).await, Some(base));
}
