use std::time::{Duration, SystemTime};

use hololive_dbtest::TestDatabase;
use time::Duration as Span;
use tokio_util::sync::CancellationToken;

use super::super::{ALLOWANCE, ALLOWANCE_WINDOW};
use super::{
    Fake, MEMBER, about, fetched, held, make_due, now, page, runner, session, stored, want,
};
use crate::xtimeline::client::{Budget, Fetched};

const RESET: Duration = Duration::from_mins(14);

fn nearly_spent() -> Budget {
    Budget {
        remaining: Some(10),
        reset: Some(SystemTime::now() + RESET),
    }
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_renewed_allowance_does_not_shorten_the_wait_for_the_x_limit() {
    let db = TestDatabase::new().await;
    let at = now();
    want(&db, MEMBER, at - Span::days(8), 0).await;
    let fake = Fake::new([Ok(Fetched {
        page: page(&[(30, at - Span::hours(1))], Some("older")),
        budget: nearly_spent(),
    })]);
    let mut runner = runner(session(&db).await, &fake);
    runner.account.spent = ALLOWANCE - 1;
    runner.account.window -= ALLOWANCE_WINDOW.saturating_sub(Duration::from_mins(2));

    runner.cycle(&CancellationToken::new()).await;

    assert!(about(held(&runner), RESET), "{:?}", held(&runner));
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn an_emptied_timeline_still_waits_for_the_x_limit() {
    let db = TestDatabase::new().await;
    let at = now();
    want(&db, MEMBER, at - Span::days(8), 0).await;
    let fake = Fake::new([
        Ok(fetched(page(&[(30, at - Span::days(9))], Some("older")))),
        Ok(Fetched {
            page: page(&[], Some("end")),
            budget: nearly_spent(),
        }),
    ]);
    let mut runner = runner(session(&db).await, &fake);
    runner.cycle(&CancellationToken::new()).await;
    make_due(&db, MEMBER).await;

    runner.cycle(&CancellationToken::new()).await;

    assert_eq!(stored(&db, MEMBER).await.last_error, "timeline_emptied");
    assert!(about(held(&runner), RESET), "{:?}", held(&runner));
}
