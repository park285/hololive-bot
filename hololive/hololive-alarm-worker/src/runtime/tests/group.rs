use std::future::pending;
use std::time::Duration;

use hololive_shared::failure::{Failure, render};
use hololive_shared::lifecycle::{self, Options, Reporter};
use tokio::time::Instant;
use tokio_util::sync::CancellationToken;

use crate::runtime::{Group, Runner};

async fn run_group(runners: Vec<Runner>, stop_after: Option<Duration>) -> Result<(), Failure> {
    let group = Group::default();
    let (started, stopping) = (group.clone(), group);
    let options = Options {
        shutdown_timeout: Duration::from_secs(10),
        start: move |token: CancellationToken, reporter: Reporter| {
            for runner in runners {
                started.spawn(runner, &token, &reporter);
            }
        },
        on_signal: |_: &'static str| {},
        shutdown: move |deadline: Instant| async move {
            stopping
                .stop(deadline - Duration::from_secs(4))
                .await
                .map_or(Ok(()), Err)
        },
    };
    lifecycle::run_until(options, async move {
        match stop_after {
            Some(after) => tokio::time::sleep(after).await,
            None => pending().await,
        }
        "test"
    })
    .await
}

fn cooperative(name: &'static str) -> Runner {
    Runner::new(name, |token: CancellationToken| async move {
        token.cancelled().await;
    })
}

#[tokio::test(start_paused = true)]
async fn a_panicking_runner_fails_the_process_and_stops_its_siblings() {
    let panicking = Runner::new("boom", |_token| async move {
        tokio::time::sleep(Duration::from_millis(10)).await;
        panic!("runner exploded");
    });

    let failure = run_group(vec![cooperative("sibling"), panicking], None)
        .await
        .expect_err("a runner panic is a process failure");

    let text = render(&failure);
    assert!(text.contains("alarm worker runner boom stopped"), "{text}");
    assert!(text.contains("runner exploded"), "{text}");
}

#[tokio::test(start_paused = true)]
async fn a_runner_returning_before_shutdown_is_not_an_error() {
    let returning = Runner::new("returns", |_token| async move {});

    run_group(
        vec![cooperative("sibling"), returning],
        Some(Duration::from_millis(50)),
    )
    .await
    .expect("a normal return is not a failure");
}

#[tokio::test(start_paused = true)]
async fn shutdown_names_the_runners_that_ignore_cancellation() {
    let stubborn = Runner::new("stubborn", |_token| pending::<()>());

    let failure = run_group(
        vec![cooperative("cooperative"), stubborn],
        Some(Duration::from_millis(50)),
    )
    .await
    .expect_err("a runner past the deadline is reported");

    let text = render(&failure);
    assert!(
        text.contains("alarm worker runners did not stop before the deadline: stubborn"),
        "{text}"
    );
}
