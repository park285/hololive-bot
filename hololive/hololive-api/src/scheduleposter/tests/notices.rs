use std::time::Duration;

use super::fixture::{Fixture, SOPHIA};
use super::posts::{published_with_post, retitle};
use crate::scheduleposter::{NoticeKind, NoticeStatus};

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
        .settle_notice(&notice, NoticeStatus::Sent, 3)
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
        .settle_notice(&notice, NoticeStatus::Skipped, 7)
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
        .settle_notice(&published, NoticeStatus::Sent, 2)
        .await
        .expect("settle");
    assert_eq!(
        stored(&fx).await,
        ["published:-:sent:2", "changed:201:sent:2"]
    );
    assert_eq!(fx.store.claim_notice(LEASE).await.expect("claim"), None);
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
        .settle_notice(&published, NoticeStatus::Skipped, 0)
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
        .settle_notice(&changed, NoticeStatus::Sent, 1)
        .await
        .expect("settle");
    assert_eq!(
        stored(&fx).await,
        ["published:-:skipped:-", "changed:201:sent:1"]
    );
}
