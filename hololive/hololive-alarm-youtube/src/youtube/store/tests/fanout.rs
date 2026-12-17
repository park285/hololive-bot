use std::collections::HashSet;
use std::time::Duration;

use hololive_shared::contracts::youtube::OutboxKind;
use hololive_shared::postgres::Statement;

use super::{Fixture, ROOM};
use crate::youtube::store::{ApplyOutcome, Audience, FanoutTargets, Outbox, StoreError};

const PAUSE: Statement = Statement::asset(
    "INSERT INTO kakao_room_delivery_pauses (room_id, reason, paused_at) VALUES ($1, 'room_not_joined', now())",
);
const ROOMS: Statement = Statement::asset(
    "SELECT COALESCE(array_agg(room_id::text ORDER BY room_id), '{}') FROM youtube_notification_delivery WHERE outbox_id = $1",
);
const OUTBOX_STATE: Statement = Statement::asset(
    "SELECT status || ':' || attempt_count || ':' || (sent_at IS NOT NULL) || ':' || (locked_at IS NULL)
     FROM youtube_notification_outbox WHERE id = $1",
);
const RELEASE: Statement = Statement::asset(
    "UPDATE youtube_notification_outbox SET next_attempt_at = now(), locked_at = NULL WHERE id = $1",
);
const SUBSCRIBE: Statement = Statement::asset(
    "INSERT INTO alarms (room_id, user_id, channel_id, alarm_types, host_id)
     VALUES ($1, 'user', $2, $3::text[]::alarm_type[], $4)",
);
const MEKPARK: &str = "UC3OH5FKQ3qtl4uRme_vZTgA";

fn targets(rooms: &[&str], suppressed: &[&str]) -> FanoutTargets {
    FanoutTargets {
        rooms: rooms.iter().map(|room| (*room).to_owned()).collect(),
        suppressed: suppressed
            .iter()
            .map(|room| (*room).to_owned())
            .collect::<HashSet<_>>(),
    }
}

async fn claimed(fx: &Fixture, content_id: &str) -> Outbox {
    let id = fx.outbox(content_id, Duration::ZERO).await;
    let mut claimed = fx.store.claim_fanout(8).await.expect("claim fanout");
    assert_eq!(
        claimed.iter().map(|outbox| outbox.id).collect::<Vec<_>>(),
        [id]
    );
    claimed.remove(0)
}

async fn rooms(fx: &Fixture, outbox_id: i64) -> Vec<String> {
    fx.scalar(&ROOMS, &[&outbox_id]).await
}

async fn outbox_state(fx: &Fixture, outbox_id: i64) -> String {
    fx.scalar(&OUTBOX_STATE, &[&outbox_id]).await
}

#[tokio::test]
async fn fanout_creates_one_child_per_room_and_skips_paused_and_suppressed_rooms() {
    let fx = Fixture::new().await;
    let outbox = claimed(&fx, "video-0001").await;
    fx.run(&PAUSE, &[&"room-paused"]).await;
    let wanted = targets(
        &[ROOM, " room-2 ", "room-2", "room-paused", "room-live"],
        &["room-live"],
    );

    let report = fx
        .store
        .materialize_fanout(&outbox, &wanted)
        .await
        .expect("materialize");

    assert_eq!(report.result.outcome, ApplyOutcome::Applied);
    assert_eq!(
        (report.delivery_count, report.paused, report.suppressed),
        (2, 1, 1)
    );
    assert!(!report.no_targets);
    assert_eq!(rooms(&fx, outbox.id).await, [ROOM, "room-2"]);
    assert_eq!(fx.store.claim_fanout(8).await.expect("claim again"), []);

    let replay = fx
        .store
        .materialize_fanout(&outbox, &wanted)
        .await
        .expect("replayed materialize");
    assert_eq!(replay.result.outcome, ApplyOutcome::Applied);
    assert_eq!(rooms(&fx, outbox.id).await, [ROOM, "room-2"]);
}

#[tokio::test]
async fn fanout_refuses_a_claimed_outbox_that_already_has_a_child_subset() {
    let fx = Fixture::new().await;
    let outbox = claimed(&fx, "video-0001").await;
    fx.delivery(outbox.id, ROOM).await;

    let breach = fx
        .store
        .materialize_fanout(&outbox, &targets(&[ROOM, "room-2"], &[]))
        .await
        .expect_err("partial child set");

    assert!(
        matches!(breach.error, StoreError::Atomicity { .. }),
        "{}",
        breach.error
    );
    assert_eq!(rooms(&fx, outbox.id).await, [ROOM]);
}

#[tokio::test]
async fn fanout_without_targets_completes_the_outbox() {
    let fx = Fixture::new().await;
    let outbox = claimed(&fx, "video-0001").await;
    fx.run(&PAUSE, &[&"room-paused"]).await;

    let report = fx
        .store
        .materialize_fanout(&outbox, &targets(&["room-paused"], &[]))
        .await
        .expect("materialize");

    assert!(report.no_targets);
    assert_eq!(report.paused, 1);
    assert_eq!(rooms(&fx, outbox.id).await, Vec::<String>::new());
    assert_eq!(outbox_state(&fx, outbox.id).await, "SENT:0:true:true");
}

#[tokio::test]
async fn fanout_failures_retry_with_backoff_until_the_retry_budget_is_spent() {
    let fx = Fixture::new().await;
    let outbox = claimed(&fx, "video-0001").await;

    let first = fx
        .store
        .apply_fanout_failure(&outbox, "subscriber lookup failed")
        .await
        .expect("first failure");
    assert_eq!(first.outcome, ApplyOutcome::Applied);
    assert_eq!(outbox_state(&fx, outbox.id).await, "PENDING:1:false:true");
    let stale = fx
        .store
        .apply_fanout_failure(&outbox, "subscriber lookup failed")
        .await
        .expect_err("released lock");
    assert_eq!(stale.result.outcome, ApplyOutcome::Conflict);

    fx.run(&RELEASE, &[&outbox.id]).await;
    let again = fx.store.claim_fanout(8).await.expect("reclaim").remove(0);
    fx.store
        .apply_fanout_failure(&again, "subscriber lookup failed")
        .await
        .expect("second failure");
    assert_eq!(outbox_state(&fx, outbox.id).await, "FAILED:2:false:true");
}

#[tokio::test]
async fn subscribers_are_resolved_from_alarm_rows_by_kind_and_mekpark_host() {
    let fx = Fixture::new().await;
    for (room, channel, types, host) in [
        ("room-live", "UCchannel", vec!["LIVE"], ""),
        ("room-shorts", "UCchannel", vec!["SHORTS"], ""),
        ("room-other", "UCother", vec!["LIVE"], ""),
        ("room-lyra", MEKPARK, vec!["LIVE"], "kiyosumi-lyra"),
        ("room-mira", MEKPARK, vec!["LIVE"], "reimei-mira"),
        ("room-all", MEKPARK, vec!["LIVE"], ""),
    ] {
        fx.run(&SUBSCRIBE, &[&room, &channel, &types, &host]).await;
    }

    let live = fx
        .store
        .subscriber_rooms("UCchannel", OutboxKind::NewVideo, Audience::Channel)
        .await
        .expect("channel");
    assert_eq!(live, ["room-live"]);
    let shorts = fx
        .store
        .subscriber_rooms("UCchannel", OutboxKind::NewShort, Audience::Channel)
        .await
        .expect("shorts");
    assert_eq!(shorts, ["room-shorts"]);

    let hosts = ["kiyosumi-lyra".to_owned()];
    let members = Audience::Members {
        unit_matched: true,
        hosts: &hosts,
    };
    let mut lyra = fx
        .store
        .subscriber_rooms(MEKPARK, OutboxKind::LiveStream, members)
        .await
        .expect("members");
    lyra.sort();
    assert_eq!(lyra, ["room-all", "room-lyra"]);
}
