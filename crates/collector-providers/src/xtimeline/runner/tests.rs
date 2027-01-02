use std::assert_matches;
use std::collections::{HashSet, VecDeque};
use std::future::{Future, ready};
use std::sync::Mutex;
use std::time::{Duration, SystemTime};

use hololive_db::postgres::{Pool, Querier, Statement};
use hololive_dbtest::TestDatabase;
use hololive_model::contracts::xtimeline::{Author, Post};
use hololive_shared::rfc3339::Timestamp;
use time::{Duration as Span, OffsetDateTime};
use tokio::time::Instant;
use tokio_util::sync::CancellationToken;

use super::{
    ALLOWANCE, ALLOWANCE_WINDOW, HANDOVER, Pacing, RunError, Runner, SESSION_HOLD,
    SESSION_HOLD_MAX, Scan, Spread, Target, session_hold, verify_session,
};
use crate::xtimeline::client::{Budget, ClientError, Fetched, Timeline};
use crate::xtimeline::wire::Page;

mod functions;
mod hold;

const COLLECTOR_ROLE: &str = "hololive_collector_c";
const OTHER_SLOT_ROLE: &str = "hololive_collector_d";
const UNBOUND_ROLE: &str = "hololive_collector_unbound";
const MEMBER: &str = "1000000000000000001";
const OTHER: &str = "2000000000000000002";
const REFRESH: Duration = Duration::from_mins(10);
const SLACK: Duration = Duration::from_secs(5);

const WANT: Statement = Statement::asset(
    "INSERT INTO public.x_timeline_targets(x_user_id, wanted_from, wanted_until, due_at)
    VALUES ($1, $2, $2::timestamptz + interval '30 days', now() - $3 * interval '1 second')",
);
const MAKE_DUE: Statement =
    Statement::asset("UPDATE public.x_timeline_targets SET due_at = now() WHERE x_user_id = $1");
const TARGET: Statement = Statement::asset(
    "SELECT covered_from, newest_entry_id, failures, last_error,
        round(extract(epoch FROM due_at - now()))::integer, collected_at IS NOT NULL
    FROM public.x_timeline_targets WHERE x_user_id = $1",
);
const STORED: Statement = Statement::asset(
    "SELECT post_id, payload->>'text' FROM public.x_timeline_posts WHERE x_user_id = $1 ORDER BY posted_at DESC",
);

#[derive(Debug, PartialEq)]
struct Stored {
    covered_from: Option<OffsetDateTime>,
    newest_entry: Option<String>,
    failures: i32,
    last_error: String,
    due_in_secs: i32,
    collected: bool,
}

type Call = (String, Option<String>);

#[derive(Default)]
struct Fake {
    replies: Mutex<VecDeque<Result<Fetched, ClientError>>>,
    calls: Mutex<Vec<Call>>,
}

impl Fake {
    fn new(replies: impl IntoIterator<Item = Result<Fetched, ClientError>>) -> Self {
        Self {
            replies: Mutex::new(replies.into_iter().collect()),
            calls: Mutex::default(),
        }
    }

    fn calls(&self) -> Vec<Call> {
        self.calls.lock().expect("calls").clone()
    }
}

impl Timeline for &Fake {
    fn page(
        &self,
        user_id: &str,
        cursor: Option<&str>,
    ) -> impl Future<Output = Result<Fetched, ClientError>> + Send {
        let call = (user_id.to_owned(), cursor.map(str::to_owned));
        self.calls.lock().expect("calls").push(call);
        let reply = self.replies.lock().expect("replies").pop_front();
        ready(reply.expect("an unexpected page request"))
    }
}

fn now() -> OffsetDateTime {
    let now = OffsetDateTime::now_utc();
    now.replace_nanosecond(0).expect("whole second")
}

fn post(id: u64, at: OffsetDateTime) -> Post {
    Post {
        id: id.to_string(),
        author: Author {
            id: MEMBER.to_owned(),
            name: "Member".to_owned(),
        },
        posted_at: Timestamp::new(at).expect("posted_at"),
        text: format!("post {id}"),
        reply: false,
        photos: Vec::new(),
        quote: None,
    }
}

fn page(posts: &[(u64, OffsetDateTime)], bottom: Option<&str>) -> Page {
    let ids = posts.iter().map(|(id, _)| *id);
    let times = posts.iter().map(|(_, at)| *at);
    Page {
        posts: posts.iter().map(|(id, at)| post(*id, *at)).collect(),
        entries: posts.len(),
        newest_entry: ids.clone().max(),
        oldest_entry: ids.min(),
        reach: times.min().and_then(Timestamp::new),
        bottom: bottom.map(str::to_owned),
    }
}

fn fetched(page: Page) -> Fetched {
    Fetched {
        page,
        budget: Budget::default(),
    }
}

async fn want(db: &TestDatabase, user_id: &str, wanted_from: OffsetDateTime, due_for_secs: i32) {
    let lease = db.pool().acquire().await.expect("admin lease");
    lease
        .execute(&WANT, &[&user_id, &wanted_from, &f64::from(due_for_secs)])
        .await
        .expect("target");
}

async fn stored(db: &TestDatabase, user_id: &str) -> Stored {
    let lease = db.pool().acquire().await.expect("admin lease");
    let row = lease
        .query_one(&TARGET, &[&user_id])
        .await
        .expect("target row");
    Stored {
        covered_from: row.get(0),
        newest_entry: row.get(1),
        failures: row.get(2),
        last_error: row.get(3),
        due_in_secs: row.get(4),
        collected: row.get(5),
    }
}

async fn posts(db: &TestDatabase, user_id: &str) -> Vec<(String, String)> {
    let lease = db.pool().acquire().await.expect("admin lease");
    let rows = lease.query(&STORED, &[&user_id]).await.expect("posts");
    rows.iter().map(|row| (row.get(0), row.get(1))).collect()
}

async fn session(db: &TestDatabase) -> Pool {
    db.open_session_pool(COLLECTOR_ROLE).await
}

fn runner(pool: Pool, fake: &Fake) -> Runner<&Fake> {
    let none = Spread::new(Duration::ZERO, Duration::ZERO);
    let mut runner = Runner::new(pool, fake);
    runner.pacing = Pacing {
        wake: none,
        refresh: Spread::new(REFRESH, REFRESH),
        page_gap: none,
        target_gap: none,
        resume_slack: none,
    };
    runner
}

fn held(runner: &Runner<&Fake>) -> Duration {
    let resume = runner.account.resume;
    resume.saturating_duration_since(Instant::now())
}

fn about(actual: Duration, expected: Duration) -> bool {
    (expected.saturating_sub(SLACK)..=expected).contains(&actual)
}

fn near(actual: i32, expected: Duration) -> bool {
    let expected = i32::try_from(expected.as_secs()).expect("seconds");
    (expected - 5..=expected).contains(&actual)
}

async fn make_due(db: &TestDatabase, user_id: &str) {
    let lease = db.pool().acquire().await.expect("admin lease");
    lease.execute(&MAKE_DUE, &[&user_id]).await.expect("due");
}

fn rejected() -> Result<Fetched, ClientError> {
    Err(ClientError::Rejected {
        status: 401,
        codes: vec![32],
    })
}

fn deep_pages(at: OffsetDateTime, newest: u64) -> Vec<Result<Fetched, ClientError>> {
    (0..20_u8)
        .map(|depth| {
            let posted = at - Span::hours(i64::from(depth) + 1);
            let entry = (newest - u64::from(depth), posted);
            Ok(fetched(page(&[entry], Some("older"))))
        })
        .collect()
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn the_first_scan_pages_back_to_the_wanted_window() {
    let db = TestDatabase::new().await;
    let at = now();
    let wanted_from = at - Span::days(8);
    want(&db, MEMBER, wanted_from, 0).await;
    let old = at - Span::days(9);
    let fake = Fake::new([
        Ok(fetched(page(
            &[(30, at - Span::hours(1)), (21, at - Span::days(1))],
            Some("older"),
        ))),
        Ok(fetched(page(
            &[(21, at - Span::days(1)), (11, old)],
            Some("oldest"),
        ))),
    ]);
    let pool = session(&db).await;
    verify_session(&pool).await.expect("collector c session");

    let mut runner = runner(pool, &fake);
    runner.cycle(&CancellationToken::new()).await;

    assert_eq!(held(&runner), Duration::ZERO);
    assert_eq!(
        fake.calls(),
        [
            (MEMBER.to_owned(), None),
            (MEMBER.to_owned(), Some("older".to_owned()))
        ]
    );
    let target = stored(&db, MEMBER).await;
    assert_eq!(target.covered_from, Some(old));
    assert_eq!(target.newest_entry.as_deref(), Some("30"));
    assert_eq!((target.failures, target.last_error.as_str()), (0, ""));
    assert!(target.collected && near(target.due_in_secs, REFRESH));
    let ids: Vec<String> = posts(&db, MEMBER)
        .await
        .into_iter()
        .map(|(id, _)| id)
        .collect();
    assert_eq!(ids, ["30", "21", "11"]);
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_later_scan_stops_at_the_known_entry_and_keeps_the_coverage() {
    let db = TestDatabase::new().await;
    let at = now();
    want(&db, MEMBER, at - Span::days(8), 0).await;
    let old = at - Span::days(9);
    let fake = Fake::new([
        Ok(fetched(page(
            &[(30, at - Span::hours(2)), (11, old)],
            Some("older"),
        ))),
        Ok(fetched(page(
            &[(32, at), (30, at - Span::hours(2))],
            Some("older"),
        ))),
    ]);
    let mut runner = runner(session(&db).await, &fake);
    runner.cycle(&CancellationToken::new()).await;
    make_due(&db, MEMBER).await;

    runner.cycle(&CancellationToken::new()).await;

    assert_eq!(fake.calls().len(), 2);
    let target = stored(&db, MEMBER).await;
    assert_eq!(target.covered_from, Some(old));
    assert_eq!(target.newest_entry.as_deref(), Some("32"));
    assert_eq!(posts(&db, MEMBER).await.len(), 3);
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn an_edited_post_replaces_the_stored_copy() {
    let db = TestDatabase::new().await;
    let at = now();
    want(&db, MEMBER, at - Span::days(8), 0).await;
    let mut edited = page(&[(30, at - Span::days(9))], Some("older"));
    edited.posts[0].text = "edited".to_owned();
    let fake = Fake::new([
        Ok(fetched(page(&[(30, at - Span::days(9))], Some("older")))),
        Ok(fetched(edited)),
    ]);
    let mut runner = runner(session(&db).await, &fake);
    runner.cycle(&CancellationToken::new()).await;
    make_due(&db, MEMBER).await;

    runner.cycle(&CancellationToken::new()).await;

    assert_eq!(
        posts(&db, MEMBER).await,
        [("30".to_owned(), "edited".to_owned())]
    );
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_timeline_that_ends_covers_the_wanted_window_once_it_ends_there_twice() {
    let db = TestDatabase::new().await;
    let at = now();
    let wanted_from = at - Span::days(8);
    want(&db, MEMBER, wanted_from, 0).await;
    let only = || Ok(fetched(page(&[(30, at - Span::days(1))], Some("older"))));
    let end = || Ok(fetched(page(&[], Some("end"))));
    let fake = Fake::new([only(), end(), only(), end(), only()]);
    let mut runner = runner(session(&db).await, &fake);

    runner.cycle(&CancellationToken::new()).await;

    assert_eq!(fake.calls().len(), 2);
    let once = stored(&db, MEMBER).await.covered_from;
    assert_eq!(once, Some(at - Span::days(1)));
    make_due(&db, MEMBER).await;
    runner.cycle(&CancellationToken::new()).await;

    assert_eq!(fake.calls().len(), 4);
    assert_eq!(stored(&db, MEMBER).await.covered_from, Some(wanted_from));
    make_due(&db, MEMBER).await;
    runner.cycle(&CancellationToken::new()).await;

    assert_eq!(fake.calls().len(), 5);
    assert_eq!(stored(&db, MEMBER).await.covered_from, Some(wanted_from));
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn an_end_at_another_place_is_not_taken_as_the_end_of_the_timeline() {
    let db = TestDatabase::new().await;
    let at = now();
    want(&db, MEMBER, at - Span::days(8), 0).await;
    let end = || Ok(fetched(page(&[], Some("end"))));
    let fake = Fake::new([
        Ok(fetched(page(&[(30, at - Span::days(1))], Some("older")))),
        end(),
        Ok(fetched(page(&[(30, at - Span::days(1))], Some("older")))),
        Ok(fetched(page(&[(20, at - Span::days(3))], Some("oldest")))),
        end(),
    ]);
    let mut runner = runner(session(&db).await, &fake);
    runner.cycle(&CancellationToken::new()).await;
    make_due(&db, MEMBER).await;

    runner.cycle(&CancellationToken::new()).await;

    assert_eq!(fake.calls().len(), 5);
    let target = stored(&db, MEMBER).await;
    assert_eq!(target.covered_from, Some(at - Span::days(3)));
    assert_eq!(posts(&db, MEMBER).await.len(), 2);
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_failed_page_records_the_reason_and_leaves_other_targets_running() {
    let db = TestDatabase::new().await;
    let at = now();
    want(&db, MEMBER, at - Span::days(8), 60).await;
    want(&db, OTHER, at - Span::days(8), 0).await;
    let fake = Fake::new([Err(ClientError::Status(500)), Ok(fetched(page(&[], None)))]);

    let mut runner = runner(session(&db).await, &fake);
    runner.cycle(&CancellationToken::new()).await;

    assert_eq!(held(&runner), Duration::ZERO);
    let failed = stored(&db, MEMBER).await;
    assert_eq!(
        (
            failed.failures,
            failed.last_error.as_str(),
            failed.collected
        ),
        (1, "upstream_http_500", false)
    );
    assert!(near(failed.due_in_secs, REFRESH));
    assert!(stored(&db, OTHER).await.collected);
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_rejected_session_stops_the_cycle_before_other_targets() {
    let db = TestDatabase::new().await;
    let at = now();
    want(&db, MEMBER, at - Span::days(8), 60).await;
    want(&db, OTHER, at - Span::days(8), 0).await;
    let fake = Fake::new([rejected()]);

    let mut runner = runner(session(&db).await, &fake);
    runner.cycle(&CancellationToken::new()).await;

    assert!(about(held(&runner), SESSION_HOLD));
    assert_eq!(fake.calls(), [(MEMBER.to_owned(), None)]);
    let rejected = stored(&db, MEMBER).await;
    assert_eq!(rejected.last_error, "session_rejected");
    assert!(near(rejected.due_in_secs, HANDOVER));
    let waiting = stored(&db, OTHER).await;
    assert!(!waiting.collected && waiting.due_in_secs <= 0);
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_nearly_spent_request_budget_holds_after_publishing() {
    let db = TestDatabase::new().await;
    let at = now();
    want(&db, MEMBER, at - Span::days(8), 60).await;
    want(&db, OTHER, at - Span::days(8), 0).await;
    let spent = Budget {
        remaining: Some(10),
        reset: Some(SystemTime::now() + Duration::from_mins(5)),
    };
    let fake = Fake::new([Ok(Fetched {
        page: page(&[(30, at - Span::hours(1))], Some("older")),
        budget: spent,
    })]);

    let mut runner = runner(session(&db).await, &fake);
    runner.cycle(&CancellationToken::new()).await;

    assert!(about(held(&runner), Duration::from_mins(5)));
    let target = stored(&db, MEMBER).await;
    assert_eq!(target.covered_from, Some(at - Span::hours(1)));
    assert_eq!(fake.calls().len(), 1);
    assert!(!stored(&db, OTHER).await.collected);
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn collection_is_reserved_for_collector_slot_logins() {
    let db = TestDatabase::new().await;
    let slot = db.open_session_pool(OTHER_SLOT_ROLE).await;
    verify_session(&slot).await.expect("collector d session");
    let other = db.open_session_pool(UNBOUND_ROLE).await;
    assert_matches!(verify_session(&other).await, Err(RunError::Session(_)));
    want(&db, MEMBER, now() - Span::days(8), 0).await;
    functions::assert_reports_refused(&other).await;
    let fake = Fake::default();

    runner(other, &fake).cycle(&CancellationToken::new()).await;

    assert_eq!(fake.calls(), Vec::<Call>::new());
    assert!(!stored(&db, MEMBER).await.collected);
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn shutdown_during_a_page_request_leaves_the_target_for_the_next_refresh() {
    let db = TestDatabase::new().await;
    want(&db, MEMBER, now() - Span::days(8), 0).await;
    let fake = Fake::default();
    let shutdown = CancellationToken::new();
    shutdown.cancel();

    runner(session(&db).await, &fake).cycle(&shutdown).await;

    assert_eq!(fake.calls(), Vec::<Call>::new());
    assert_eq!(stored(&db, MEMBER).await.failures, 0);
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_rejected_account_leaves_its_target_to_another_collector() {
    let db = TestDatabase::new().await;
    let at = now();
    want(&db, MEMBER, at - Span::days(8), 0).await;
    let first = Fake::new([rejected()]);
    let second = Fake::new([Ok(fetched(page(&[], None)))]);
    let mut held_back = runner(session(&db).await, &first);
    let mut other = runner(db.open_session_pool(OTHER_SLOT_ROLE).await, &second);
    held_back.cycle(&CancellationToken::new()).await;
    make_due(&db, MEMBER).await;

    held_back.cycle(&CancellationToken::new()).await;
    assert!(!stored(&db, MEMBER).await.collected);
    other.cycle(&CancellationToken::new()).await;

    assert_eq!(first.calls().len(), 1);
    assert_eq!(second.calls(), [(MEMBER.to_owned(), None)]);
    let taken = stored(&db, MEMBER).await;
    assert!(taken.collected && taken.last_error.is_empty());
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_page_that_arrives_clears_earlier_rejections() {
    let db = TestDatabase::new().await;
    want(&db, MEMBER, now() - Span::days(8), 0).await;
    let fake = Fake::new([Ok(fetched(page(&[], None))), rejected()]);
    let mut runner = runner(session(&db).await, &fake);
    runner.account.rejections = 3;

    runner.cycle(&CancellationToken::new()).await;
    assert_eq!(runner.account.rejections, 0);
    make_due(&db, MEMBER).await;
    runner.cycle(&CancellationToken::new()).await;

    assert!(about(held(&runner), SESSION_HOLD));
}

#[test]
fn repeated_rejections_lengthen_the_hold_up_to_six_hours() {
    let holds: Vec<u64> = (1..=6)
        .map(|rejections| session_hold(rejections).as_secs() / 60)
        .collect();
    assert_eq!(holds, [30, 60, 120, 240, 360, 360]);
    assert_eq!(session_hold(u32::MAX), SESSION_HOLD_MAX);
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn an_account_stops_at_its_hourly_allowance_and_keeps_what_it_read() {
    let db = TestDatabase::new().await;
    let at = now();
    want(&db, MEMBER, at - Span::days(8), 60).await;
    want(&db, OTHER, at - Span::days(8), 0).await;
    let fake = Fake::new([Ok(fetched(page(
        &[(30, at - Span::hours(1))],
        Some("older"),
    )))]);
    let mut runner = runner(session(&db).await, &fake);
    runner.account.spent = ALLOWANCE - 1;

    runner.cycle(&CancellationToken::new()).await;

    assert_eq!(fake.calls().len(), 1);
    assert!(about(held(&runner), ALLOWANCE_WINDOW));
    let target = stored(&db, MEMBER).await;
    assert_eq!(target.covered_from, Some(at - Span::hours(1)));
    assert!(target.collected && !stored(&db, OTHER).await.collected);
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_window_beyond_the_page_limit_is_paged_once_and_then_only_joined() {
    let db = TestDatabase::new().await;
    let at = now();
    want(&db, MEMBER, at - Span::days(8), 0).await;
    let top = page(&[(1001, at), (1000, at - Span::hours(1))], Some("older"));
    let fake = Fake::new(deep_pages(at, 1000).into_iter().chain([Ok(fetched(top))]));
    let mut runner = runner(session(&db).await, &fake);

    runner.cycle(&CancellationToken::new()).await;

    assert_eq!(fake.calls().len(), 20);
    let limited = stored(&db, MEMBER).await;
    assert_eq!(limited.covered_from, Some(at - Span::hours(20)));
    assert_eq!(limited.newest_entry.as_deref(), Some("1000"));

    make_due(&db, MEMBER).await;
    runner.cycle(&CancellationToken::new()).await;

    assert_eq!(fake.calls().len(), 21);
    let joined = stored(&db, MEMBER).await;
    assert_eq!(joined.covered_from, Some(at - Span::hours(20)));
    assert_eq!(joined.newest_entry.as_deref(), Some("1001"));
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_page_limit_is_forgotten_once_another_collector_shortened_the_coverage() {
    let db = TestDatabase::new().await;
    let at = now();
    want(&db, MEMBER, at - Span::days(8), 0).await;
    let rest = [
        Ok(fetched(page(&[(2000, at)], Some("older")))),
        Ok(fetched(page(&[(1000, at - Span::days(9))], Some("oldest")))),
    ];
    let first = Fake::new(deep_pages(at, 1000).into_iter().chain(rest));
    let second = Fake::new([Ok(Fetched {
        page: page(&[(2000, at)], Some("older")),
        budget: Budget {
            remaining: Some(10),
            reset: None,
        },
    })]);
    let mut limited = runner(session(&db).await, &first);
    limited.cycle(&CancellationToken::new()).await;
    make_due(&db, MEMBER).await;
    runner(db.open_session_pool(OTHER_SLOT_ROLE).await, &second)
        .cycle(&CancellationToken::new())
        .await;
    assert_eq!(stored(&db, MEMBER).await.covered_from, Some(at));
    make_due(&db, MEMBER).await;

    limited.cycle(&CancellationToken::new()).await;

    assert_eq!(first.calls().len(), 22);
    let target = stored(&db, MEMBER).await;
    assert_eq!(target.covered_from, Some(at - Span::days(9)));
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_scan_that_lost_its_place_pages_back_again_after_the_page_limit() {
    let db = TestDatabase::new().await;
    let at = now();
    want(&db, MEMBER, at - Span::days(8), 0).await;
    let spent = Budget {
        remaining: Some(10),
        reset: Some(SystemTime::now() + Duration::from_mins(5)),
    };
    let apart = Fetched {
        page: page(&[(2000, at)], Some("older")),
        budget: spent,
    };
    let rejoined = [
        Ok(fetched(page(&[(2000, at)], Some("older")))),
        Ok(fetched(page(&[(1000, at - Span::days(9))], Some("oldest")))),
    ];
    let pages = deep_pages(at, 1000).into_iter().chain([Ok(apart)]);
    let fake = Fake::new(pages.chain(rejoined));
    let mut runner = runner(session(&db).await, &fake);
    runner.cycle(&CancellationToken::new()).await;
    make_due(&db, MEMBER).await;

    runner.cycle(&CancellationToken::new()).await;

    assert_eq!(fake.calls().len(), 21);
    assert_eq!(stored(&db, MEMBER).await.covered_from, Some(at));
    runner.account.resume = Instant::now();
    make_due(&db, MEMBER).await;
    runner.cycle(&CancellationToken::new()).await;

    assert_eq!(fake.calls().len(), 23);
    let target = stored(&db, MEMBER).await;
    assert_eq!(target.covered_from, Some(at - Span::days(9)));
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn an_empty_first_page_of_a_known_timeline_is_a_failure() {
    let db = TestDatabase::new().await;
    let at = now();
    let old = at - Span::days(9);
    want(&db, MEMBER, at - Span::days(8), 0).await;
    let fake = Fake::new([
        Ok(fetched(page(&[(30, old)], Some("older")))),
        Ok(fetched(page(&[], Some("end")))),
    ]);
    let mut runner = runner(session(&db).await, &fake);
    runner.cycle(&CancellationToken::new()).await;
    make_due(&db, MEMBER).await;

    runner.cycle(&CancellationToken::new()).await;

    let target = stored(&db, MEMBER).await;
    assert_eq!(
        (target.failures, target.last_error.as_str()),
        (1, "timeline_emptied")
    );
    assert_eq!(target.covered_from, Some(old));
    assert_eq!(target.newest_entry.as_deref(), Some("30"));
    assert!(near(target.due_in_secs, REFRESH));
    assert_eq!(held(&runner), Duration::ZERO);
}

#[test]
fn entries_of_other_accounts_alone_cover_nothing() {
    let at = now();
    let target = Target {
        user_id: MEMBER.to_owned(),
        wanted_from: at - Span::days(8),
        covered_from: None,
        newest_entry: None,
        claimed_at: at,
    };
    let foreign = Page {
        entries: 3,
        bottom: Some("older".to_owned()),
        ..Page::default()
    };
    let spent = Budget {
        remaining: Some(10),
        reset: None,
    };
    let mut scan = Scan::default();

    assert_eq!(scan.absorb(&target, false, foreign, spent), None);

    assert_eq!(scan.covered_from(&target, at, false), at);
}

#[test]
fn a_spread_picks_inside_its_bounds() {
    let (min, max) = (Duration::from_secs(2), Duration::from_secs(6));
    let spread = Spread::new(min, max);
    assert_eq!(spread.at(0), min);
    assert_eq!(spread.at(4_000_000_000), max);
    for roll in [1, 4_000_000_001, u64::MAX / 2, u64::MAX] {
        assert!((min..=max).contains(&spread.at(roll)), "{roll}");
    }
    assert_eq!(Spread::new(max, max).at(u64::MAX), max);
    let picks: HashSet<Duration> = (0..8).map(|_| spread.pick()).collect();
    assert!(picks.len() > 1 && picks.iter().all(|pick| (min..=max).contains(pick)));
}
