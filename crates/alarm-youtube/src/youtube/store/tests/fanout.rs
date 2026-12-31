use std::assert_matches;
use std::time::Duration;

use hololive_db::postgres::Statement;
use hololive_model::contracts::youtube::OutboxKind;
use hololive_shared::mekparkhost::identify;

use super::{Fixture, ROOM};
use crate::youtube::store::{ApplyOutcome, Outbox, StoreError};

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

fn targets(rooms: &[&str]) -> Vec<String> {
    rooms.iter().map(|room| (*room).to_owned()).collect()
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
async fn fanout_creates_one_child_per_room() {
    let fx = Fixture::new().await;
    let outbox = claimed(&fx, "video-0001").await;
    let wanted = targets(&[ROOM, " room-2 ", "room-2"]);

    let report = fx
        .store
        .materialize_fanout(&outbox, &wanted)
        .await
        .expect("materialize");

    assert_eq!(report.result.outcome, ApplyOutcome::Applied);
    assert_eq!(report.delivery_count, 2);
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
        .materialize_fanout(&outbox, &targets(&[ROOM, "room-2"]))
        .await
        .expect_err("partial child set");

    assert_matches!(
        breach.error,
        StoreError::Atomicity { .. },
        "{}",
        breach.error
    );
    assert_eq!(rooms(&fx, outbox.id).await, [ROOM]);
}

#[tokio::test]
async fn fanout_without_targets_completes_the_outbox() {
    let fx = Fixture::new().await;
    let outbox = claimed(&fx, "video-0001").await;

    let report = fx
        .store
        .materialize_fanout(&outbox, &[])
        .await
        .expect("materialize");

    assert!(report.no_targets);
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
        .subscriber_rooms("UCchannel", OutboxKind::NewVideo, None)
        .await
        .expect("channel");
    assert_eq!(live, ["room-live"]);
    let shorts = fx
        .store
        .subscriber_rooms("UCchannel", OutboxKind::NewShort, None)
        .await
        .expect("shorts");
    assert_eq!(shorts, ["room-shorts"]);

    let identity = identify(MEKPARK, "#清澄ライラ");
    let mut lyra = fx
        .store
        .subscriber_rooms(MEKPARK, OutboxKind::LiveStream, Some(&identity))
        .await
        .expect("members");
    lyra.sort();
    assert_eq!(lyra, ["room-all", "room-lyra"]);

    let identity = identify(MEKPARK, "メンバーシップ解禁 #UNIT_B");
    let mut unidentified = fx
        .store
        .subscriber_rooms(MEKPARK, OutboxKind::LiveStream, Some(&identity))
        .await
        .expect("unidentified host");
    unidentified.sort();
    assert_eq!(unidentified, ["room-all", "room-lyra", "room-mira"]);
}
