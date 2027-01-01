use crate::projection::model::TargetSpec;
use std::time::{Duration, SystemTime};

use hololive_db::postgres::Statement;
use hololive_model::contracts::sourceobservation::ObservationKind;

use super::super::{Refreshed, Refresher};
use super::support::{
    CHANNEL_A, Fixture, Membership, Scope, Static, must_refresh, projection_now, target, wall_now,
};

const CONTENT: [&str; 2] = ["shorts_list", "video_list"];
const VIDEO: [&str; 1] = ["video_live_check"];
const EXPIRE_CURRENT: Statement = Statement::asset(
    "UPDATE youtube_collection_projection_generations SET valid_until = now() - interval '1 second'
     WHERE status = 'CURRENT'",
);

struct Steps<'a> {
    f: &'a Fixture,
    refresher: Refresher,
    base: SystemTime,
}

type Expectation<'a> = (i64, &'a [(Scope<'a>, bool)]);

impl Steps<'_> {
    fn new(f: &Fixture, base: SystemTime) -> Steps<'_> {
        Steps {
            f,
            refresher: f.refresher(Duration::from_hours(1)),
            base,
        }
    }

    async fn refresh(&mut self, offset: Duration, targets: &[&TargetSpec]) -> Refreshed {
        let owned: Vec<TargetSpec> = targets.iter().map(|spec| (*spec).clone()).collect();
        must_refresh(
            &mut self.refresher,
            &Static::new(&owned, &[]),
            self.base + offset,
        )
        .await
    }

    async fn view(&self, generation: i64, specs: &[&TargetSpec]) -> Vec<(i64, Option<SystemTime>)> {
        let mut rows = Vec::with_capacity(specs.len());
        for spec in specs {
            let row = self.f.membership(generation, spec).await;
            rows.push((row.member_since, row.not_before));
        }
        rows
    }

    async fn expect(&self, expected: Expectation<'_>) {
        let (proof, checks) = expected;
        let mut observed = Vec::with_capacity(checks.len());
        for (scope, _) in checks {
            observed.push(self.f.membership_valid(*scope, proof).await);
        }
        let wanted: Vec<bool> = checks.iter().map(|(_, want)| *want).collect();
        assert_eq!(observed, wanted, "{checks:?}");
    }

    async fn refresh_expect(
        &mut self,
        offset: Duration,
        targets: &[&TargetSpec],
        expected: Expectation<'_>,
    ) {
        self.refresh(offset, targets).await;
        self.expect(expected).await;
    }
}

fn membership_targets() -> [TargetSpec; 4] {
    let mut video = target(
        "vid-1",
        ObservationKind::VideoLiveCheck,
        20,
        Duration::from_mins(2),
    );
    video.not_before = Some(projection_now() + Duration::from_mins(1));
    [
        target(
            CHANNEL_A,
            ObservationKind::CommunityPage,
            40,
            Duration::from_mins(2),
        ),
        target(
            "channel:b",
            ObservationKind::VideoList,
            50,
            Duration::from_mins(5),
        ),
        video,
        target(
            "vid-2",
            ObservationKind::VideoLiveCheck,
            20,
            Duration::from_mins(2),
        ),
    ]
}

async fn freshness_only_keeps_generation(
    s: &mut Steps<'_>,
    targets: &mut [TargetSpec; 4],
) -> (i64, Membership) {
    let [community, videos, video, _] = targets;
    let first = s.refresh(Duration::ZERO, &[community, videos, video]).await;
    let initial = s.f.membership(first.generation, community).await;
    video.not_before = Some(projection_now() + Duration::from_mins(3));
    let freshness = s
        .refresh(Duration::from_mins(1), &[community, videos, video])
        .await;
    let fresh_video = s.view(first.generation, &[video]).await;
    let observed = (
        initial.member_since,
        freshness.changed,
        freshness.generation,
        fresh_video,
    );
    assert_eq!(
        observed,
        (
            first.generation,
            false,
            first.generation,
            vec![(first.generation, video.not_before)]
        )
    );
    (first.generation, initial)
}

async fn unrelated_add_carries_membership(
    s: &mut Steps<'_>,
    targets: &[TargetSpec; 4],
    first: i64,
    initial: &Membership,
) {
    let [community, videos, video, added] = targets;
    let second = s
        .refresh(Duration::from_mins(2), &[community, videos, video, added])
        .await;
    let carried = s.f.membership(second.generation, community).await;
    let views = s.view(second.generation, &[video, added]).await;
    assert_eq!((second.changed, second.generation == first), (true, false));
    assert_eq!(
        (carried.member_since, carried.created_at),
        (first, initial.created_at)
    );
    assert_eq!(
        views,
        [(first, video.not_before), (second.generation, None)]
    );
}

async fn own_cadence_change_resets_only_itself(
    s: &mut Steps<'_>,
    targets: &mut [TargetSpec; 4],
    first: i64,
) {
    targets[1].poll_interval = Duration::from_mins(10);
    let [community, videos, video, added] = &*targets;
    let third = s
        .refresh(Duration::from_mins(3), &[community, videos, video, added])
        .await;
    let views = s.view(third.generation, &[videos, community]).await;
    assert_eq!((views[0].0, views[1].0), (third.generation, first));
}

#[tokio::test]
async fn refresh_carries_membership_only_for_unchanged_targets() {
    let f = Fixture::new().await;
    let mut s = Steps::new(&f, projection_now());
    let mut targets = membership_targets();
    let (first, initial) = freshness_only_keeps_generation(&mut s, &mut targets).await;
    unrelated_add_carries_membership(&mut s, &targets, first, &initial).await;
    own_cadence_change_resets_only_itself(&mut s, &mut targets, first).await;
    let [community, videos, video, added] = &targets;
    let removed = s
        .refresh(Duration::from_mins(4), &[videos, video, added])
        .await;
    let readded = s
        .refresh(Duration::from_mins(5), &[community, videos, video, added])
        .await;
    let again = f.membership(readded.generation, community).await;
    let observed = (
        removed.changed,
        readded.changed,
        again.member_since,
        again.created_at > initial.created_at,
    );
    assert_eq!(observed, (true, true, readded.generation, true));
}

fn scope_targets() -> [TargetSpec; 4] {
    [
        target(
            CHANNEL_A,
            ObservationKind::VideoList,
            50,
            Duration::from_mins(5),
        ),
        target(
            CHANNEL_A,
            ObservationKind::ShortsList,
            50,
            Duration::from_mins(5),
        ),
        target(
            "vid-1",
            ObservationKind::VideoLiveCheck,
            20,
            Duration::from_mins(2),
        ),
        target(
            "vid-2",
            ObservationKind::VideoLiveCheck,
            20,
            Duration::from_mins(2),
        ),
    ]
}

const CONTENT_SCOPE: Scope<'static> = (&CONTENT, true, CHANNEL_A, 2);
const EXACT_SCOPE: Scope<'static> = (&VIDEO, true, "vid-1", 1);
const GLOBAL_SCOPE: Scope<'static> = (&VIDEO, false, "global", 1);
const UNRELATED_SCOPE: Scope<'static> = (&VIDEO, true, "vid-2", 1);

async fn scope_changes_invalidate_proof(s: &mut Steps<'_>, targets: &mut [TargetSpec; 4]) -> i64 {
    let proof = s
        .refresh(Duration::ZERO, &[&targets[0], &targets[1], &targets[2]])
        .await
        .generation;
    let empty: Scope<'_> = (&[], true, CHANNEL_A, 0);
    let drift: Scope<'_> = (&CONTENT, true, CHANNEL_A, 1);
    s.expect((
        proof,
        &[
            (CONTENT_SCOPE, true),
            (GLOBAL_SCOPE, true),
            (empty, false),
            (drift, false),
        ],
    ))
    .await;
    let snapshot = targets.clone();
    s.refresh_expect(
        Duration::from_secs(1),
        &snapshot.each_ref(),
        (
            proof,
            &[
                (CONTENT_SCOPE, true),
                (EXACT_SCOPE, true),
                (GLOBAL_SCOPE, false),
            ],
        ),
    )
    .await;
    targets[1].poll_interval = Duration::from_mins(10);
    let snapshot = targets.clone();
    s.refresh_expect(
        Duration::from_secs(2),
        &snapshot.each_ref(),
        (proof, &[(CONTENT_SCOPE, false)]),
    )
    .await;
    targets[2].enabled = false;
    let snapshot = targets.clone();
    s.refresh_expect(
        Duration::from_secs(3),
        &snapshot.each_ref(),
        (proof, &[(EXACT_SCOPE, false)]),
    )
    .await;
    proof
}

async fn reenabled_target_survives_only_without_removal(
    s: &mut Steps<'_>,
    targets: &[TargetSpec; 4],
) -> i64 {
    let [videos, shorts, other, unrelated] = targets;
    let proof = s
        .refresh(Duration::from_secs(4), &[videos, shorts, other, unrelated])
        .await
        .generation;
    s.expect((proof, &[(EXACT_SCOPE, true)])).await;
    s.refresh(Duration::from_secs(5), &[videos, shorts, unrelated])
        .await;
    let latest = s
        .refresh(Duration::from_secs(6), &[videos, shorts, other, unrelated])
        .await
        .generation;
    s.expect((proof, &[(EXACT_SCOPE, false)])).await;
    latest
}

#[tokio::test]
async fn membership_validity_follows_job_scope() {
    let f = Fixture::new().await;
    let mut s = Steps::new(&f, wall_now());
    let mut targets = scope_targets();
    scope_changes_invalidate_proof(&mut s, &mut targets).await;
    targets[2].enabled = true;
    let latest = reenabled_target_survives_only_without_removal(&mut s, &targets).await;
    s.expect((latest, &[(UNRELATED_SCOPE, true)])).await;
    f.exec(&EXPIRE_CURRENT, &[]).await;
    s.expect((latest, &[(UNRELATED_SCOPE, false)])).await;
}
