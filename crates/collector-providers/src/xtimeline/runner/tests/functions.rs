use hololive_db::postgres::{self, Json, Pool, Querier, Statement, ToSql};
use hololive_dbtest::TestDatabase;
use hololive_model::contracts::xtimeline::{Author, Post};
use hololive_shared::rfc3339::Timestamp;
use serde_json::{Value, json};
use time::{Duration as Span, OffsetDateTime};

use super::super::{CLAIM, FAIL, LEASE, PUBLISH, millis};
use super::{MEMBER, OTHER, near, now, post, posts, session, stored, want};
use crate::pgquery::{query, query_one};

const THIRD: &str = "3000000000000000003";
const LAPSED: &str = "4000000000000000004";
const DUE_IN: i32 = 60_000;

const HOLD_ROW: Statement =
    Statement::asset("SELECT 1 FROM public.x_timeline_targets WHERE x_user_id = $1 FOR UPDATE");
const OLD_ROW: Statement = Statement::asset(
    "INSERT INTO public.x_timeline_posts(post_id, x_user_id, posted_at, schema_version, payload, collected_at)
    VALUES ($1, $2, $3, 1, $4, now())",
);

async fn publish(
    pool: &Pool,
    user_id: &str,
    window: (OffsetDateTime, OffsetDateTime),
    due_in: i32,
    listed: &Value,
) -> Result<i32, postgres::Error> {
    let (covered_from, started) = window;
    let newest: Option<String> = None;
    let params: [&(dyn ToSql + Sync); 6] = [
        &user_id,
        &started,
        &covered_from,
        &newest,
        &due_in,
        &Json(listed),
    ];
    let row = query_one(pool, &PUBLISH, &params).await?;
    Ok(row.get(0))
}

async fn fail(
    pool: &Pool,
    user_id: &str,
    reason: &str,
    due_in: i32,
) -> Result<bool, postgres::Error> {
    let params: [&(dyn ToSql + Sync); 3] = [&user_id, &reason, &due_in];
    let row = query_one(pool, &FAIL, &params).await?;
    Ok(row.get(0))
}

pub(super) async fn assert_reports_refused(pool: &Pool) {
    let at = now();
    let published = publish(pool, MEMBER, (at, at), DUE_IN, &json!([])).await;
    published.expect_err("publish");
    fail(pool, MEMBER, "timeout", DUE_IN)
        .await
        .expect_err("fail");
}

async fn claim(pool: &Pool, limit: i32) -> Vec<String> {
    let params: [&(dyn ToSql + Sync); 2] = [&limit, &millis(LEASE)];
    let rows = query(pool, &CLAIM, &params).await.expect("claim");
    let mut claimed: Vec<String> = rows.iter().map(|row| row.get(0)).collect();
    claimed.sort();
    claimed
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn publish_keeps_thirty_days_of_posts_whoever_wrote_them() {
    let db = TestDatabase::new().await;
    let at = now();
    want(&db, MEMBER, at - Span::days(8), 0).await;
    let stale = at - Span::days(31);
    let left_over = Post {
        id: "7".to_owned(),
        author: Author {
            id: OTHER.to_owned(),
            name: "Other".to_owned(),
        },
        posted_at: Timestamp::new(stale).expect("posted_at"),
        ..post(7, stale)
    };
    let admin = db.pool().acquire().await.expect("admin lease");
    let params: [&(dyn ToSql + Sync); 4] = [&"7", &OTHER, &stale, &Json(&left_over)];
    admin.execute(&OLD_ROW, &params).await.expect("old row");
    let listed = json!([post(30, at - Span::days(1)), post(20, stale)]);
    let pool = session(&db).await;

    let kept = publish(&pool, MEMBER, (at - Span::days(40), at), DUE_IN, &listed).await;

    assert_eq!(kept.expect("publish"), 1);
    assert_eq!(
        posts(&db, MEMBER).await,
        [("30".to_owned(), "post 30".to_owned())]
    );
    assert_eq!(posts(&db, OTHER).await, Vec::<(String, String)>::new());
    let covered = stored(&db, MEMBER).await.covered_from.expect("coverage");
    assert!((covered - (at - Span::days(30))).abs() < Span::seconds(10));
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn publish_refuses_a_report_it_cannot_vouch_for() {
    let db = TestDatabase::new().await;
    let at = now();
    want(&db, MEMBER, at - Span::days(8), 0).await;
    let pool = session(&db).await;
    let (none, object) = (json!([]), json!({}));
    let undated = json!([{"id": "5", "author": {"id": MEMBER}}]);
    let later = at + Span::minutes(1);
    for (user_id, window, due_in, listed) in [
        (MEMBER, (at, later), DUE_IN, &none),
        (MEMBER, (later, at), DUE_IN, &none),
        (MEMBER, (at, at), 999, &none),
        (MEMBER, (at, at), 3_600_001, &none),
        (MEMBER, (at, at), DUE_IN, &object),
        (MEMBER, (at, at), DUE_IN, &undated),
        (OTHER, (at, at), DUE_IN, &none),
    ] {
        let refused = publish(&pool, user_id, window, due_in, listed).await;
        assert!(refused.is_err(), "{user_id} {window:?} {due_in} {listed}");
    }
    assert!(!stored(&db, MEMBER).await.collected);
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_failure_report_needs_a_plain_reason_and_a_known_target() {
    let db = TestDatabase::new().await;
    want(&db, MEMBER, now() - Span::days(8), 0).await;
    let pool = session(&db).await;
    for (reason, due_in) in [("Bad reason", DUE_IN), ("", DUE_IN), ("timeout", 999)] {
        let refused = fail(&pool, MEMBER, reason, due_in).await;
        assert!(refused.is_err(), "{reason:?} {due_in}");
    }

    assert!(
        !fail(&pool, OTHER, "timeout", DUE_IN)
            .await
            .expect("unknown")
    );
    assert!(fail(&pool, MEMBER, "timeout", DUE_IN).await.expect("known"));

    let failed = stored(&db, MEMBER).await;
    assert_eq!(
        (failed.failures, failed.last_error.as_str()),
        (1, "timeout")
    );
    assert!(near(failed.due_in_secs, std::time::Duration::from_mins(1)));
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_target_another_collector_is_claiming_is_passed_over() {
    let db = TestDatabase::new().await;
    let at = now();
    want(&db, MEMBER, at - Span::days(8), 60).await;
    want(&db, OTHER, at - Span::days(8), 30).await;
    let mut holder = db.pool().acquire().await.expect("holder");
    let tx = holder.transaction().await.expect("begin");
    tx.query_one(&HOLD_ROW, &[&MEMBER]).await.expect("held row");

    assert_eq!(claim(&session(&db).await, 1).await, [OTHER]);

    tx.rollback().await.expect("rollback");
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn claim_leases_the_earliest_due_targets_up_to_its_limit() {
    let db = TestDatabase::new().await;
    let at = now();
    want(&db, MEMBER, at - Span::days(8), 30).await;
    want(&db, OTHER, at - Span::days(8), 60).await;
    want(&db, THIRD, at - Span::days(8), 0).await;
    want(&db, LAPSED, at - Span::days(40), 90).await;
    let pool = session(&db).await;

    assert_eq!(claim(&pool, 2).await, [MEMBER, OTHER]);

    assert!(stored(&db, THIRD).await.due_in_secs <= 0);
    assert!(near(stored(&db, MEMBER).await.due_in_secs, LEASE));
    assert_eq!(claim(&pool, 0).await, Vec::<String>::new());
    assert_eq!(claim(&pool, 5).await, [THIRD]);
}
