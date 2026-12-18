use std::time::{Duration, SystemTime};

use hololive_db::postgres::{Querier, Statement};
use hololive_model::contracts::sourceobservation::{
    ChannelListCoverageV1, Completeness, Continuity, LeaseProof, ObservationKind,
    ShortsListCoverageV1, marshal_payload_v1,
};
use hololive_youtube_canonical::model::system_time;
use hololive_youtube_reconcile::content::{self, Coverage, Entity, Evidence, State};

use super::super::consumer::content::state::{load, load_slots};
use super::contentkit::{CONTENT_KINDS, Content, VIDEO, shorts, videos};
use super::support::{CHANNEL, at, shift};

const COMPLETE: Completeness = Completeness::Complete;
const BASE: &str = "2026-08-14T01:00:00Z";
const ORDERS: [[usize; 3]; 6] = [
    [0, 1, 2],
    [0, 2, 1],
    [1, 0, 2],
    [1, 2, 0],
    [2, 0, 1],
    [2, 1, 0],
];

struct Step {
    hours: u64,
    ids: &'static [&'static str],
}

async fn publish_at(content: &Content, (base, epoch): (&LeaseProof, i64), step: &Step) {
    let slot = shift(at(BASE), Duration::from_hours(step.hours));
    let proof = content
        .fixture
        .move_lease(base, base.fence_epoch + epoch, slot)
        .await;
    let id = content.publish(videos(&proof, COMPLETE, step.ids)).await;
    content
        .fixture
        .execute(
            "UPDATE source_observations SET received_at = scheduled_for + INTERVAL '1 second' WHERE id = $1",
            &[&id],
        )
        .await;
    content.consume().await;
}

async fn convergence(content: &Content) -> Vec<String> {
    let rows = content
        .fixture
        .admin()
        .await
        .query(
            &Statement::asset(
                "SELECT video_id, missing_since_effective_at IS NOT NULL, withdrawn_at IS NOT NULL, consecutive_absence_slots
                 FROM youtube_content_evidence_clocks ORDER BY video_id",
            ),
            &[],
        )
        .await
        .expect("clocks");
    rows.iter()
        .map(|row| {
            let (id, missing, withdrawn, slots): (String, bool, bool, i16) =
                (row.get(0), row.get(1), row.get(2), row.get(3));
            format!("{id}|missing={missing}|withdrawn={withdrawn}|slots={slots}")
        })
        .collect()
}

async fn assert_orders_converge(steps: &[Step; 3], want: &[&str]) {
    for order in ORDERS {
        let content = Content::new(Duration::ZERO).await;
        let base = content.proof.clone();
        for (offset, index) in (1..).zip(order) {
            publish_at(&content, (&base, offset), &steps[index]).await;
        }
        assert_eq!(convergence(&content).await, want, "order {order:?}");
    }
}

#[tokio::test]
async fn positive_then_two_complete_negatives_converge_in_every_order() {
    let steps = [
        Step {
            hours: 0,
            ids: &[VIDEO],
        },
        Step { hours: 1, ids: &[] },
        Step { hours: 2, ids: &[] },
    ];
    assert_orders_converge(&steps, &["vid-a|missing=true|withdrawn=true|slots=2"]).await;
}

#[tokio::test]
async fn late_positive_clears_only_the_newer_video_in_every_order() {
    let steps = [
        Step {
            hours: 0,
            ids: &[VIDEO, "vid-b"],
        },
        Step { hours: 1, ids: &[] },
        Step {
            hours: 3,
            ids: &["vid-b"],
        },
    ];
    let want = [
        "vid-a|missing=true|withdrawn=true|slots=2",
        "vid-b|missing=false|withdrawn=false|slots=0",
    ];
    assert_orders_converge(&steps, &want).await;
}

fn coverage() -> ChannelListCoverageV1 {
    ChannelListCoverageV1 {
        channel_id: CHANNEL.to_owned(),
        max_results: 10,
        exhausted: true,
        ..ChannelListCoverageV1::default()
    }
}

fn late_positive(base: SystemTime) -> Evidence {
    Evidence {
        kind: ObservationKind::VideoList,
        observation_id: 0,
        observation_key: String::new(),
        evidence_sha256: String::new(),
        scope_sha256: String::new(),
        scheduled_for: base,
        effective_at: base,
        received_at: base,
        completeness: Completeness::Partial,
        continuity: Continuity::Contiguous,
        videos: vec![Entity {
            video_id: VIDEO.to_owned(),
            channel_id: CHANNEL.to_owned(),
            title: "late positive".to_owned(),
            ..Entity::default()
        }],
        coverage: Coverage::Videos(coverage()),
    }
}

async fn seed_slots(content: &Content, slots: [SystemTime; 2]) {
    let raw = marshal_payload_v1(&coverage()).expect("coverage");
    for slot in slots {
        content
            .fixture
            .execute(
                "INSERT INTO youtube_content_absence_slots (
                     channel_id, observation_kind, scheduled_for, evidence_sha256, effective_at, received_at, scope_sha256, coverage
                 ) VALUES ('UC_TEST', 'video_list', $1, decode(repeat('ee', 32), 'hex'), $1, $1, decode(repeat('ee', 32), 'hex'), $2::text::jsonb)",
                &[&slot, &raw],
            )
            .await;
    }
}

#[tokio::test]
async fn loader_replays_absence_slots_in_scheduled_order() {
    let content = Content::bare(Duration::ZERO).await;
    let base = system_time(at(BASE));
    let (first, second) = (
        base + Duration::from_hours(1),
        base + Duration::from_hours(2),
    );
    seed_slots(&content, [second, first]).await;
    let mut lease = content.fixture.runtime.acquire().await.expect("lease");
    let tx = lease.transaction().await.expect("tx");
    for setting in [
        "SET LOCAL enable_indexscan = off",
        "SET LOCAL enable_indexonlyscan = off",
        "SET LOCAL enable_bitmapscan = off",
    ] {
        tx.execute(&Statement::asset(setting), &[])
            .await
            .expect("planner setting");
    }
    let evidence = late_positive(base);
    let mut state = State {
        channel_id: CHANNEL.to_owned(),
        ..State::default()
    };
    load_slots(&tx, &mut state, ObservationKind::VideoList, &evidence)
        .await
        .expect("load slots");
    drop(tx);
    let decision = content::reduce(state, &evidence, Duration::from_hours(1)).expect("reduce");
    assert_eq!(decision.clocks.len(), 1);
    let clock = &decision.clocks[0];
    assert_eq!(clock.entity.video_id, VIDEO);
    assert_eq!(
        (
            clock.first_absence_scheduled_for,
            clock.second_absence_scheduled_for
        ),
        (Some(first), Some(second))
    );
    assert_eq!(
        (
            clock.clock.missing_since_effective_at,
            clock.clock.last_negative_effective_at
        ),
        (Some(first), Some(second))
    );
    assert_eq!(clock.consecutive_absence_slots, 2);
    assert_eq!(clock.withdrawn_at, Some(second));
}

#[tokio::test]
async fn only_absence_capable_observations_lock_unlisted_videos_and_clocks() {
    for kind in CONTENT_KINDS {
        let content = Content::for_kind(Duration::ZERO, kind).await;
        let list = if kind == ObservationKind::ShortsList {
            shorts
        } else {
            videos
        };
        content
            .publish(list(&content.proof, COMPLETE, &[VIDEO, "vid-b"]))
            .await;
        content.consume().await;
        let mut evidence = observed_video(kind);
        let mut lease = content.fixture.runtime.acquire().await.expect("lease");
        for (completeness, continuity, unlocked) in [
            (
                Completeness::Partial,
                Continuity::GapUnresolved,
                &["vid-b"][..],
            ),
            (COMPLETE, Continuity::GapUnresolved, &["vid-b"][..]),
            (COMPLETE, Continuity::Contiguous, &[][..]),
        ] {
            evidence.completeness = completeness;
            evidence.continuity = continuity;
            let tx = lease.transaction().await.expect("tx");
            let state = load(&tx, CHANNEL, &evidence).await.expect("load videos");
            assert!(state.videos.contains_key(VIDEO));
            assert_eq!(state.videos.len(), 2 - unlocked.len());
            assert_unlocked(&content, &evidence, unlocked).await;
            tx.rollback().await.expect("release locks");
        }
    }
}

fn observed_video(kind: ObservationKind) -> Evidence {
    let mut evidence = late_positive(system_time(at(BASE)));
    evidence.kind = kind;
    if kind == ObservationKind::ShortsList {
        evidence.videos[0].is_short = true;
        evidence.coverage = Coverage::Shorts(ShortsListCoverageV1 {
            channel_id: CHANNEL.to_owned(),
            max_results: 10,
            exhausted: true,
            ..ShortsListCoverageV1::default()
        });
    }
    evidence
}

async fn assert_unlocked(content: &Content, evidence: &Evidence, unlocked: &[&str]) {
    for query in [
        "SELECT video_id FROM youtube_videos FOR UPDATE SKIP LOCKED",
        "SELECT video_id FROM youtube_content_evidence_clocks FOR UPDATE SKIP LOCKED",
    ] {
        let available = content.fixture.strings(query, &[]).await;
        assert_eq!(
            available, unlocked,
            "{query} {:?} {:?} {:?}",
            evidence.kind, evidence.completeness, evidence.continuity
        );
    }
}

#[tokio::test]
async fn loader_leaves_unused_history_unlocked() {
    let mut content = Content::new(Duration::ZERO).await;
    let raw = marshal_payload_v1(&coverage()).expect("coverage");
    content
        .fixture
        .execute(
            "INSERT INTO youtube_videos (video_id, channel_id, title, first_seen_at, last_seen_at)
             SELECT 'legacy-' || n, 'UC_TEST', 'legacy-' || n, TIMESTAMPTZ '2026-07-01 00:00:00Z', TIMESTAMPTZ '2026-07-01 00:00:00Z'
             FROM generate_series(1, 20) AS n",
            &[],
        )
        .await;
    content
        .fixture
        .execute(
            "INSERT INTO youtube_content_absence_slots (
                 channel_id, observation_kind, scheduled_for, evidence_sha256, effective_at, received_at, scope_sha256, coverage
             )
             SELECT 'UC_TEST', 'video_list', at, decode(repeat('ee', 32), 'hex'), at, at, decode(repeat('ee', 32), 'hex'), $1::text::jsonb
             FROM generate_series(TIMESTAMPTZ '2026-08-01 00:00:00Z', TIMESTAMPTZ '2026-08-01 19:00:00Z', INTERVAL '1 hour') AS at",
            &[&raw],
        )
        .await;
    content.publish_consume(COMPLETE, &[VIDEO]).await;
    let locked_videos: i64 = content
        .fixture
        .scalar(
            "SELECT count(video_id) FILTER (WHERE xmax::text <> '0') FROM youtube_videos WHERE video_id LIKE 'legacy-%'",
            &[],
        )
        .await;
    let slots: String = content
        .fixture
        .scalar(
            "SELECT concat_ws('|', count(scheduled_for) FILTER (WHERE xmax::text <> '0'), count(scheduled_for))
             FROM youtube_content_absence_slots WHERE scheduled_for < TIMESTAMPTZ '2026-08-14 00:00:00Z'",
            &[],
        )
        .await;
    assert_eq!(locked_videos, 0);
    assert_eq!(slots, "0|20");
    assert!(!content.missing(VIDEO).await);
}
