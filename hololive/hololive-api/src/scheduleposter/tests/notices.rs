use std::time::Duration;

use super::fixture::{Fixture, SOPHIA};
use super::posts::{published_with_post, retitle};
use crate::scheduleposter::{Error, NoticeKind, NoticeStatus, Settlement};

const LEASE: Duration = Duration::from_secs(60);

#[tokio::test]
async fn notices_are_leased_once_reclaimed_after_expiry_and_settled() {
    let fx = Fixture::new().await;
    fx.confirm_101().await;
    assert!(fx.record(101, "2026-11-09", "잡담").await);

    let notice = fx
        .store
        .claim_notice(LEASE)
        .await
        .expect("claim")
        .expect("notice");
    assert_eq!(notice.kind, NoticeKind::Published);
    assert_eq!(
        (notice.poster_id, notice.channel_id.as_str(), notice.post_id),
        (101, SOPHIA, None)
    );
    assert!(notice.claimed_at >= notice.created_at);
    assert_eq!(fx.store.claim_notice(LEASE).await.expect("claim"), None);

    fx.exec(
        "UPDATE schedule_poster_notices SET lease_until = now() - interval '1 second'",
        &[],
    )
    .await;
    let notice = fx
        .store
        .claim_notice(LEASE)
        .await
        .expect("claim")
        .expect("reclaimed");
    assert_eq!(
        fx.store.notice_change_posts(&notice).await.expect("posts"),
        Vec::<i64>::new()
    );
    fx.store
        .settle_notice(&notice, Settlement::sent(3, true))
        .await
        .expect("settle");
    let stored = fx
        .texts("SELECT status || ':' || COALESCE(rooms::text, '-') FROM schedule_poster_notices")
        .await;
    assert_eq!(stored, ["sent:3"]);
    assert_eq!(fx.store.claim_notice(LEASE).await.expect("claim"), None);
}

#[tokio::test]
async fn skipped_notices_store_no_rooms_and_do_not_block_the_next_extraction() {
    let fx = Fixture::new().await;
    let revision = fx.confirm_101().await;
    assert!(fx.record(101, "2026-11-09", "잡담").await);
    let notice = fx
        .store
        .claim_notice(LEASE)
        .await
        .expect("claim")
        .expect("notice");
    fx.store
        .settle_notice(
            &notice,
            Settlement {
                status: NoticeStatus::Skipped,
                rooms: 7,
                absorb_siblings: true,
            },
        )
        .await
        .expect("skip");
    fx.store
        .update_week(
            101,
            revision,
            super::fixture::week("2026-11-16", "2026-11-22"),
        )
        .await
        .expect("update week");
    assert!(fx.record(101, "2026-11-16", "잡담").await);
    let stored = fx
        .texts("SELECT kind || ':' || status || ':' || COALESCE(rooms::text, '-') FROM schedule_poster_notices ORDER BY id")
        .await;
    assert_eq!(stored, ["published:skipped:-", "published:pending:-"]);
}

async fn matched(fx: &Fixture) {
    let (schedule, read) = published_with_post(fx).await;
    let recorded = fx
        .store
        .record_match(&schedule, &read, &retitle(201, "노래"))
        .await;
    assert!(recorded.expect("match"));
}

async fn stored(fx: &Fixture) -> Vec<String> {
    fx.texts("SELECT kind || ':' || COALESCE(post_id::text, '-') || ':' || status || ':' || COALESCE(rooms::text, '-') FROM schedule_poster_notices ORDER BY id")
        .await
}

#[tokio::test]
async fn a_sent_published_notice_absorbs_the_pending_changes_on_its_card() {
    let fx = Fixture::new().await;
    matched(&fx).await;
    let published = fx
        .store
        .claim_notice(LEASE)
        .await
        .expect("claim")
        .expect("published");
    assert_eq!(published.kind, NoticeKind::Published);
    assert_eq!(
        fx.store
            .notice_change_posts(&published)
            .await
            .expect("posts"),
        [201]
    );
    fx.store
        .settle_notice(&published, Settlement::sent(2, true))
        .await
        .expect("settle");
    assert_eq!(
        stored(&fx).await,
        ["published:-:sent:2", "changed:201:sent:2"]
    );
    assert_eq!(fx.store.claim_notice(LEASE).await.expect("claim"), None);
}

#[tokio::test]
async fn a_sent_notice_settled_without_absorption_leaves_the_changed_notice_pending() {
    let fx = Fixture::new().await;
    matched(&fx).await;
    let published = fx
        .store
        .claim_notice(LEASE)
        .await
        .expect("claim")
        .expect("published");
    fx.store
        .settle_notice(&published, Settlement::sent(2, false))
        .await
        .expect("settle");
    assert_eq!(
        stored(&fx).await,
        ["published:-:sent:2", "changed:201:pending:-"]
    );
}

#[tokio::test]
async fn a_skipped_published_notice_leaves_the_changed_notice_to_be_sent_on_its_own() {
    let fx = Fixture::new().await;
    matched(&fx).await;
    let published = fx
        .store
        .claim_notice(LEASE)
        .await
        .expect("claim")
        .expect("published");
    fx.store
        .settle_notice(&published, Settlement::skipped())
        .await
        .expect("skip");
    let changed = fx
        .store
        .claim_notice(LEASE)
        .await
        .expect("claim")
        .expect("changed");
    assert_eq!(
        (changed.kind, changed.post_id),
        (NoticeKind::Changed, Some(201))
    );
    assert_eq!(
        fx.store.notice_change_posts(&changed).await.expect("posts"),
        [201]
    );
    fx.store
        .settle_notice(&changed, Settlement::sent(1, true))
        .await
        .expect("settle");
    assert_eq!(
        stored(&fx).await,
        ["published:-:skipped:-", "changed:201:sent:1"]
    );
}

#[tokio::test]
async fn stale_worker_settle_after_reclaim_returns_lease_lost_and_preserves_pending_state() {
    let fx = Fixture::new().await;
    fx.confirm_101().await;
    assert!(fx.record(101, "2026-11-09", "잡담").await);

    let stale = fx
        .store
        .claim_notice(LEASE)
        .await
        .expect("claim 1")
        .expect("n1");
    fx.exec(
        "UPDATE schedule_poster_notices SET lease_until = now() - interval '1 second'",
        &[],
    )
    .await;
    let current = fx
        .store
        .claim_notice(LEASE)
        .await
        .expect("claim 2")
        .expect("n2");
    assert!(current.lease_until > stale.lease_until);

    let err = fx
        .store
        .settle_notice(&stale, Settlement::sent(5, true))
        .await
        .expect_err("stale worker must lose lease");
    assert!(matches!(err, Error::LeaseLost));
    assert_eq!(
        fx.texts("SELECT status || ':' || COALESCE(rooms::text, '-') FROM schedule_poster_notices")
            .await,
        ["pending:-"]
    );

    fx.store
        .settle_notice(&current, Settlement::sent(2, true))
        .await
        .expect("current holder settles");
    assert_eq!(
        fx.texts("SELECT status || ':' || COALESCE(rooms::text, '-') FROM schedule_poster_notices")
            .await,
        ["sent:2"]
    );
}

#[tokio::test]
async fn expired_lease_settle_before_reclaim_returns_lease_lost() {
    let fx = Fixture::new().await;
    fx.confirm_101().await;
    assert!(fx.record(101, "2026-11-09", "잡담").await);

    let notice = fx
        .store
        .claim_notice(Duration::from_millis(1))
        .await
        .expect("claim")
        .expect("notice");
    tokio::time::sleep(Duration::from_millis(20)).await;

    let err = fx
        .store
        .settle_notice(&notice, Settlement::sent(1, true))
        .await
        .expect_err("expired lease must be rejected");
    assert!(matches!(err, Error::LeaseLost));
    assert_eq!(
        fx.texts("SELECT status FROM schedule_poster_notices").await,
        ["pending"]
    );
}

#[tokio::test]
async fn settle_after_concurrent_worker_settlement_returns_lease_lost() {
    let fx = Fixture::new().await;
    fx.confirm_101().await;
    assert!(fx.record(101, "2026-11-09", "잡담").await);

    let first = fx
        .store
        .claim_notice(LEASE)
        .await
        .expect("claim 1")
        .expect("n1");
    fx.exec(
        "UPDATE schedule_poster_notices SET lease_until = now() - interval '1 second'",
        &[],
    )
    .await;
    let second = fx
        .store
        .claim_notice(LEASE)
        .await
        .expect("claim 2")
        .expect("n2");
    fx.store
        .settle_notice(&second, Settlement::sent(2, true))
        .await
        .expect("second worker settles");

    let err = fx
        .store
        .settle_notice(&first, Settlement::skipped())
        .await
        .expect_err("already settled notice must return LeaseLost");
    assert!(matches!(err, Error::LeaseLost));
    assert_eq!(
        fx.texts("SELECT status || ':' || COALESCE(rooms::text, '-') FROM schedule_poster_notices")
            .await,
        ["sent:2"]
    );
}

#[tokio::test]
async fn failed_fenced_settle_does_not_absorb_pending_changed_notices() {
    let fx = Fixture::new().await;
    matched(&fx).await;

    let stale = fx
        .store
        .claim_notice(LEASE)
        .await
        .expect("claim 1")
        .expect("n1");
    fx.exec(
        "UPDATE schedule_poster_notices SET lease_until = now() - interval '1 second' WHERE id = $1",
        &[&stale.id],
    )
    .await;
    let current = fx
        .store
        .claim_notice(LEASE)
        .await
        .expect("claim 2")
        .expect("n2");

    let err = fx
        .store
        .settle_notice(&stale, Settlement::sent(9, true))
        .await
        .expect_err("stale settle must not absorb sibling changes");
    assert!(matches!(err, Error::LeaseLost));
    assert_eq!(
        stored(&fx).await,
        ["published:-:pending:-", "changed:201:pending:-"]
    );

    fx.store
        .settle_notice(&current, Settlement::sent(2, true))
        .await
        .expect("current settle absorbs sibling changes");
    assert_eq!(
        stored(&fx).await,
        ["published:-:sent:2", "changed:201:sent:2"]
    );
}
