use hololive_shared::postgres::{Querier, Statement, Tx};
use std::time::Duration;

use super::fixture::{Fixture, SOPHIA};
use super::posts::{post, published_with_post, relevant, retitle};
use crate::scheduleposter::{
    CardRequest, Error, Notice, NoticeCard, NoticeKind, NoticeStatus, Settlement,
};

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
                rendered_extraction: None,
                rendered_posts: None,
                rendered_revisions: None,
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

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn notice_and_card_keep_one_snapshot_across_a_concurrent_reextraction() {
    let fx = Fixture::new().await;
    let notice = claimed_changed_notice(&fx).await;
    let request = CardRequest {
        member_id: 0,
        channel_id: SOPHIA.to_owned(),
        on: super::fixture::date("2026-11-10"),
    };
    let old = fx
        .store
        .notice_card(&notice, &request)
        .await
        .expect("load")
        .expect("card");
    assert_eq!(old.changed_posts, [201]);
    let mut writer = fx.db.pool().acquire().await.expect("writer");
    let tx = writer.transaction().await.expect("writer transaction");
    tx.execute(
        &Statement::asset("LOCK TABLE schedule_poster_rows IN ACCESS EXCLUSIVE MODE"),
        &[],
    )
    .await
    .expect("lock card read");
    let pid: i32 = tx
        .query_one(&Statement::asset("SELECT pg_backend_pid()"), &[])
        .await
        .expect("pid")
        .get(0);
    let (loaded, ()) = tokio::join!(
        fx.store.notice_card(&notice, &request),
        reextract_after_card_read_blocks(&fx, tx, pid)
    );
    let loaded = loaded.expect("snapshot load").expect("snapshot card");
    assert_eq!(loaded, old);
    assert!(
        loaded
            .card
            .schedule
            .changes
            .iter()
            .any(|change| change.post_id == 201)
    );
    assert_new_notice_generation(&fx, &notice, &request, &old).await;
}

#[tokio::test]
async fn settlement_does_not_absorb_a_change_rematched_to_a_new_card_generation() {
    let fx = Fixture::new().await;
    matched(&fx).await;
    let published = fx
        .store
        .claim_notice(LEASE)
        .await
        .expect("claim")
        .expect("published");
    let rendered = rendered_notice(&fx, &published).await;
    assert!(
        rendered
            .card
            .schedule
            .changes
            .iter()
            .any(|change| change.post_id == 201)
    );
    fx.exec(
        "UPDATE schedule_posters SET rows_extracted_at = clock_timestamp() WHERE id = 101",
        &[],
    )
    .await;
    fx.exec("UPDATE schedule_poster_posts SET matched_rows_at = (SELECT rows_extracted_at FROM schedule_posters WHERE id = 101) WHERE post_id = 201", &[]).await;
    fx.store
        .settle_notice(
            &published,
            Settlement::sent(1, true).rendered(&rendered.card.schedule, &rendered.revisions),
        )
        .await
        .expect("settle rendered card");
    assert_eq!(
        stored(&fx).await,
        ["published:-:sent:1", "changed:201:pending:-"]
    );
}

#[tokio::test]
async fn settlement_absorbs_only_changes_applied_on_the_rendered_card() {
    let fx = Fixture::new().await;
    matched(&fx).await;
    fx.exec(
        "UPDATE schedule_poster_changes SET kind = 'same', title_ko = NULL WHERE post_id = 201",
        &[],
    )
    .await;
    let published = fx
        .store
        .claim_notice(LEASE)
        .await
        .expect("claim")
        .expect("published");
    let rendered = rendered_notice(&fx, &published).await;
    fx.exec(
        "UPDATE schedule_poster_changes SET kind = 'content_changed', title_ko = 'newly applied' WHERE post_id = 201",
        &[],
    )
    .await;
    fx.store
        .settle_notice(
            &published,
            Settlement::sent(1, true).rendered(&rendered.card.schedule, &rendered.revisions),
        )
        .await
        .expect("settle rendered card");
    assert_eq!(
        stored(&fx).await,
        ["published:-:sent:1", "changed:201:pending:-"]
    );
}

async fn claimed_changed_notice(fx: &Fixture) -> Notice {
    matched(fx).await;
    let published = fx
        .store
        .claim_notice(LEASE)
        .await
        .expect("claim")
        .expect("published");
    fx.store
        .settle_notice(&published, Settlement::skipped())
        .await
        .expect("skip published");
    fx.store
        .claim_notice(LEASE)
        .await
        .expect("claim")
        .expect("changed")
}

async fn reextract_after_card_read_blocks(fx: &Fixture, tx: Tx<'_>, pid: i32) {
    wait_for_card_reader(fx, pid).await;
    tx.execute(
        &Statement::asset(
            "UPDATE schedule_posters SET rows_extracted_at = clock_timestamp() WHERE id = 101",
        ),
        &[],
    )
    .await
    .expect("new extraction");
    tx.execute(
        &Statement::asset(
            "UPDATE schedule_poster_rows SET title_ko = 'new generation' WHERE poster_id = 101",
        ),
        &[],
    )
    .await
    .expect("new rows");
    tx.commit().await.expect("commit new generation");
}

async fn assert_new_notice_generation(
    fx: &Fixture,
    notice: &Notice,
    request: &CardRequest,
    old: &NoticeCard,
) {
    let fresh = fx
        .store
        .notice_card(notice, request)
        .await
        .expect("fresh load")
        .expect("fresh card");
    assert_ne!(
        fresh.card.schedule.extracted_at,
        old.card.schedule.extracted_at
    );
    assert_eq!(fresh.changed_posts, Vec::<i64>::new());
    assert_eq!(fresh.card.schedule.changes, Vec::new());
    assert_eq!(fresh.card.schedule.rows[0].title_ko, "new generation");
    fx.store
        .settle_notice(notice, Settlement::skipped())
        .await
        .expect("skip stale notice");
}

async fn wait_for_card_reader(fx: &Fixture, pid: i32) {
    let started = std::time::Instant::now();
    loop {
        let row = fx.db.pool().acquire().await.expect("observer").query_opt(&Statement::asset("SELECT 1 FROM pg_stat_activity WHERE datname = current_database() AND $1 = ANY(pg_blocking_pids(pid))"), &[&pid]).await.expect("blocked reader");
        if row.is_some() {
            break;
        }
        assert!(
            started.elapsed() < Duration::from_secs(5),
            "card reader never reached the second query"
        );
        tokio::time::sleep(Duration::from_millis(5)).await;
    }
}

async fn rendered_notice(fx: &Fixture, notice: &Notice) -> NoticeCard {
    let request = CardRequest {
        member_id: 0,
        channel_id: SOPHIA.to_owned(),
        on: super::fixture::date("2026-11-10"),
    };
    fx.store
        .notice_card(notice, &request)
        .await
        .expect("render snapshot")
        .expect("card")
}

#[tokio::test]
async fn settlement_keeps_a_same_generation_change_rematched_after_a_post_extension_pending() {
    let fx = Fixture::new().await;
    matched(&fx).await;
    let published = fx
        .store
        .claim_notice(LEASE)
        .await
        .expect("claim")
        .expect("published");
    let rendered = rendered_notice(&fx, &published).await;
    rematch_extended_post(&fx).await;
    let current = fx.published("2026-11-10").await;
    assert_eq!(current.extracted_at, rendered.card.schedule.extracted_at);
    assert_eq!(current.slots()[0].row.title_ko, "새 내용");
    fx.store
        .settle_notice(
            &published,
            Settlement::sent(1, true).rendered(&rendered.card.schedule, &rendered.revisions),
        )
        .await
        .expect("settle old content");
    assert_eq!(
        stored(&fx).await,
        ["published:-:sent:1", "changed:201:pending:-"]
    );
}

async fn rematch_extended_post(fx: &Fixture) {
    let extension = post(201, super::fixture::utc("2026-11-10", 3), "告知 追記");
    assert_eq!(
        fx.store
            .insert_posts(101, &[extension])
            .await
            .expect("extend source post"),
        1
    );
    fx.store
        .record_decision(SOPHIA, 201, &relevant())
        .await
        .expect("reclassify extended post");
    let schedule = fx.published("2026-11-10").await;
    let pending = fx
        .store
        .pending_posts(&schedule, 10)
        .await
        .expect("pending extended post");
    let read = pending
        .iter()
        .find(|post| post.id == 201)
        .expect("extended post");
    assert!(
        fx.store
            .record_match(&schedule, read, &retitle(201, "새 내용"))
            .await
            .expect("rematch same extraction")
    );
}

#[tokio::test]
async fn settlement_keeps_changes_edited_after_rendering_pending() {
    let fx = Fixture::new().await;
    matched(&fx).await;
    let published = fx
        .store
        .claim_notice(LEASE)
        .await
        .expect("claim")
        .expect("published");
    let rendered = rendered_notice(&fx, &published).await;
    fx.exec("UPDATE schedule_poster_changes SET title_ko = 'edited after rendering' WHERE post_id = 201", &[]).await;
    fx.store
        .settle_notice(
            &published,
            Settlement::sent(1, true).rendered(&rendered.card.schedule, &rendered.revisions),
        )
        .await
        .expect("settle old content");
    assert_eq!(
        stored(&fx).await,
        ["published:-:sent:1", "changed:201:pending:-"]
    );
}
