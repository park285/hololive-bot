use std::io;
use std::sync::Arc;
use std::sync::atomic::{AtomicUsize, Ordering};

use hololive_db::postgres::{self, Pool, Querier, Statement};
use hololive_model::contracts::sourceobservation::Status;
use hololive_shared::failure::render;
use hololive_youtube_observation::DeadLetterInput;
use workercontract::AttemptTotals;

use super::super::error::{Fault, retryable, transient_sql_state};
use super::super::metrics::QueueObservation;
use super::fake::{Fake, FakeProjector, Recorder, fatal, harness, on, refreshed, work};
use super::support::database;

fn source(error: hololive_youtube_observation::Error) -> Fault {
    Fault::Source {
        action: "consume observation",
        source: error,
    }
}

fn query(error: postgres::Error) -> hololive_youtube_observation::Error {
    hololive_youtube_observation::Error::Query {
        action: "finalize",
        source: error,
    }
}

fn broken_pipe() -> hololive_youtube_observation::Error {
    query(postgres::Error::Dial(io::Error::from(
        io::ErrorKind::BrokenPipe,
    )))
}

#[test]
fn constructed_failures_are_classified_like_go() {
    let nested_retention = hololive_youtube_observation::Error::Retention {
        table: "source_observations",
        partial: Box::default(),
        source: Box::new(query(postgres::Error::DeadlineExceeded)),
    };
    let conflict = hololive_youtube_observation::Error::LiveSessionConflict {
        video_id: "vid".to_owned(),
        operation: "update live session",
    };
    let cases = [
        ("slot timeout", Fault::SlotTimeout, true),
        ("deadline", Fault::Deadline, true),
        (
            "wrapped deadline",
            source(query(postgres::Error::DeadlineExceeded)),
            true,
        ),
        ("nested retention deadline", source(nested_retention), true),
        (
            "acquire timeout",
            source(query(postgres::Error::AcquireTimeout)),
            true,
        ),
        ("broken pipe", source(broken_pipe()), true),
        ("live session conflict", source(conflict), true),
        (
            "pool closed",
            source(query(postgres::Error::PoolClosed)),
            false,
        ),
        (
            "claim lost",
            source(hololive_youtube_observation::Error::ClaimLost),
            false,
        ),
        (
            "unknown",
            source(fatal("unexpected canonical write failure")),
            false,
        ),
        ("no projection", Fault::NoCurrentProjection, false),
    ];
    for (name, fault, want) in cases {
        assert_eq!(retryable(&fault), want, "{name}");
    }
}

#[test]
fn transient_sql_states_match_go() {
    let transient = [
        "40001", "40P01", "55P03", "08000", "08006", "08P01", "53300", "57014", "57P01", "57P02",
        "57P03",
    ];
    let permanent = ["23505", "42P01", "22P02", "42501", "22012"];
    assert!(transient.iter().all(|code| transient_sql_state(code)));
    assert!(!permanent.iter().any(|code| transient_sql_state(code)));
}

async fn failure(pool: &Pool, setup: Option<&str>, sql: &str) -> postgres::Error {
    let mut lease = pool.acquire().await.expect("lease");
    let tx = lease.transaction().await.expect("tx");
    if let Some(setup) = setup {
        tx.batch_execute(setup).await.expect("setup");
    }
    tx.batch_execute(sql)
        .await
        .expect_err("statement must fail")
}

async fn lock_timeout(pool: &Pool) -> postgres::Error {
    let mut holder = pool.acquire().await.expect("holder");
    let held = holder.transaction().await.expect("holder tx");
    held.batch_execute("SELECT pg_advisory_xact_lock(424242)")
        .await
        .expect("hold lock");
    failure(
        pool,
        Some("SET LOCAL lock_timeout = '10ms'"),
        "SELECT pg_advisory_xact_lock(424242)",
    )
    .await
}

#[tokio::test]
async fn database_failures_from_the_runtime_role_are_classified_by_sql_state() {
    let (_db, pool) = database().await;
    let cases = [
        (lock_timeout(&pool).await, "55P03", true),
        (
            failure(
                &pool,
                Some("SET LOCAL statement_timeout = '10ms'"),
                "SELECT pg_sleep(1)",
            )
            .await,
            "57014",
            true,
        ),
        (
            failure(&pool, None, "SELECT 'x'::integer").await,
            "22P02",
            false,
        ),
        (
            failure(&pool, None, "SELECT missing_column FROM missing_table").await,
            "42P01",
            false,
        ),
        (
            failure(
                &pool,
                None,
                "CREATE TABLE public.forbidden_runtime_table (id integer)",
            )
            .await,
            "42501",
            false,
        ),
    ];
    for (error, code, want) in cases {
        assert_eq!(error.code().map(postgres::SqlState::code), Some(code));
        assert_eq!(retryable(&source(query(error))), want, "{code}");
    }
}

fn dead_letter_fake(
    consume: fn() -> hololive_youtube_observation::Error,
    letters: &Recorder<DeadLetterInput>,
    retries: &Arc<AtomicUsize>,
) -> Fake {
    let (letters, retries) = (letters.clone(), Arc::clone(retries));
    Fake {
        consume: on(move |_| std::future::ready(Err(consume()))),
        retry: on(move |_| {
            retries.fetch_add(1, Ordering::SeqCst);
            std::future::ready(Ok(Status::Pending))
        }),
        dead_letter: on(move |input| {
            letters.push(input);
            std::future::ready(Ok(()))
        }),
        ..Fake::default()
    }
}

#[tokio::test]
async fn non_retryable_consume_failure_dead_letters_without_exit() {
    let (letters, retries) = (Recorder::default(), Arc::new(AtomicUsize::new(0)));
    let poison = || fatal("invalid input syntax");
    let harness = harness(dead_letter_fake(poison, &letters, &retries));
    let observation = work(31, "ab", "UC_POISON");
    let result = harness.supervisor.process(&observation).await;
    let letters = letters.take();
    assert!(result.is_ok(), "{result:?}");
    assert_eq!(retries.load(Ordering::SeqCst), 0);
    assert_eq!(letters.len(), 1);
    assert_eq!(
        (letters[0].observation_id, letters[0].lease_token.as_str()),
        (31, observation.lease_token.as_str())
    );
    assert_eq!(letters[0].error_code, "youtube_plane_fatal");
    assert!(letters[0].error_detail.contains("invalid input syntax"));
    assert!(harness.supervisor.shared.degraded());
    assert_eq!(harness.supervisor.in_flight(), Vec::new());
}

#[tokio::test]
async fn dead_letter_detail_is_bounded_on_a_character_boundary() {
    let letters = Recorder::default();
    let long: &'static str = "가".repeat(683).leak();
    let fake = Fake {
        consume: on(move |_| std::future::ready(Err(fatal(long)))),
        dead_letter: {
            let letters = letters.clone();
            on(move |input| {
                letters.push(input);
                std::future::ready(Ok(()))
            })
        },
        ..Fake::default()
    };
    let harness = harness(fake);
    harness
        .supervisor
        .process(&work(35, "ab", "UC_LONG"))
        .await
        .expect("process");
    let detail = letters.take().remove(0).error_detail;
    let full = render(&source(fatal(long)));
    assert!(full.len() > 2048);
    assert!(full.starts_with(&detail));
    assert!((2046..=2048).contains(&detail.len()), "{}", detail.len());
}

#[tokio::test]
async fn dead_letter_claim_lost_does_not_degrade() {
    let fake = Fake {
        consume: on(|_| std::future::ready(Err(fatal("unexpected canonical write failure")))),
        dead_letter: on(|_| {
            std::future::ready(Err(hololive_youtube_observation::Error::ClaimLost))
        }),
        ..Fake::default()
    };
    let harness = harness(fake);
    let result = harness.supervisor.process(&work(32, "cd", "UC_LOST")).await;
    assert!(result.is_ok(), "{result:?}");
    assert!(!harness.supervisor.shared.degraded());
}

#[tokio::test]
async fn dead_letter_write_failure_fails_closed() {
    let fake = Fake {
        consume: on(|_| std::future::ready(Err(fatal("unexpected canonical write failure")))),
        dead_letter: on(|_| std::future::ready(Err(fatal("dead letter write failed")))),
        ..Fake::default()
    };
    let harness = harness(fake);
    let error = harness
        .supervisor
        .process(&work(33, "ef", "UC_DLQ_FAIL"))
        .await
        .expect_err("dead letter failure");
    let rendered = render(&error);
    assert!(
        rendered.contains("dead letter observation 33"),
        "{rendered}"
    );
    assert!(rendered.contains("dead letter write failed"), "{rendered}");
    assert_eq!(harness.supervisor.in_flight(), Vec::new());
}

#[tokio::test]
async fn connection_loss_during_consume_is_retried() {
    let (letters, retries) = (Recorder::default(), Arc::new(AtomicUsize::new(0)));
    let harness = harness(dead_letter_fake(broken_pipe, &letters, &retries));
    let result = harness
        .supervisor
        .process(&work(34, "ab", "UC_CONN_LOSS"))
        .await;
    assert!(result.is_ok(), "{result:?}");
    assert_eq!(
        (retries.load(Ordering::SeqCst), letters.take().len()),
        (1, 0)
    );
    assert!(!harness.supervisor.shared.degraded());
}

#[tokio::test]
async fn a_connect_timeout_during_consume_counts_as_a_timed_out_attempt() {
    let (letters, retries) = (Recorder::default(), Arc::new(AtomicUsize::new(0)));
    let connect_timeout = || query(postgres::Error::ConnectTimeout);
    let harness = harness(dead_letter_fake(connect_timeout, &letters, &retries));
    harness
        .supervisor
        .process(&work(36, "ab", "UC_CONNECT_TIMEOUT"))
        .await
        .expect("process");
    assert_eq!(
        harness.supervisor.shared.totals.snapshot().attempts,
        AttemptTotals {
            timeout: 1,
            ..AttemptTotals::default()
        }
    );
    assert_eq!(
        (retries.load(Ordering::SeqCst), letters.take().len()),
        (1, 0)
    );
}

#[tokio::test]
async fn dead_letter_degradation_outlives_projection_refresh() {
    let serialization = || query(postgres::Error::DeadlineExceeded);
    let fake = Fake {
        consume: on(move |_| std::future::ready(Err(serialization()))),
        retry: on(|_| std::future::ready(Ok(Status::DeadLetter))),
        queue: on(|()| std::future::ready(Ok(QueueObservation::default()))),
        ..Fake::default()
    };
    let harness = harness(fake);
    let supervisor = &harness.supervisor;
    supervisor
        .process(&work(41, "ef", "UC_DLQ_REFRESH"))
        .await
        .expect("process");
    let mut projector = FakeProjector {
        refresh: on(|()| std::future::ready(Ok(refreshed()))),
    };
    supervisor
        .refresh_projection(&mut projector)
        .await
        .expect("refresh");
    let after_refresh = supervisor.shared.degraded();
    supervisor.observe_queue().await;
    assert!(after_refresh);
    assert!(!supervisor.shared.degraded());
}

const TERMINATE: Statement = Statement::asset("SELECT pg_terminate_backend($1)");

async fn terminated_session_failures(pool: &Pool, admin: &Pool) -> Vec<postgres::Error> {
    let lease = pool.acquire().await.expect("lease");
    let pid: i32 = lease
        .query_one_unprepared("SELECT pg_backend_pid()")
        .await
        .expect("pid")
        .get(0);
    assert!(terminate(admin, pid).await);
    let first = lease.batch_execute("SELECT 1").await.err();
    let second = lease.batch_execute("SELECT 1").await.err();
    [first, second].into_iter().flatten().collect()
}

async fn terminate(admin: &Pool, pid: i32) -> bool {
    admin
        .acquire()
        .await
        .expect("admin")
        .query_one(&TERMINATE, &[&pid])
        .await
        .expect("terminate")
        .get(0)
}

#[tokio::test]
async fn terminated_database_session_is_classified_as_transient() {
    let (db, pool) = database().await;
    let failures = terminated_session_failures(&pool, db.pool()).await;
    assert!(!failures.is_empty());
    let classified: Vec<(String, bool)> = failures
        .into_iter()
        .map(|error| (format!("{error:?}"), retryable(&source(query(error)))))
        .collect();
    assert!(
        classified.iter().all(|(_, transient)| *transient),
        "{classified:?}"
    );
}
