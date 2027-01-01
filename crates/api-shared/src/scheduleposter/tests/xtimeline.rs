use std::assert_matches;

use hololive_shared::rfc3339::Timestamp;

use super::fixture::{Fixture, utc};
use crate::scheduleposter::Error;
use crate::scheduleposter::xtimeline::{Author, Post, XTimeline, fixture};

const USER: &str = "1001";

fn post(id: &str, user: &str, day: &str, hour: u8) -> Post {
    Post {
        id: id.to_owned(),
        author: Author {
            id: user.to_owned(),
            name: "Member".to_owned(),
        },
        posted_at: Timestamp::new(utc(day, hour)).expect("timestamp"),
        text: format!("post {id}"),
        reply: false,
        photos: Vec::new(),
        quote: None,
    }
}

const TARGETS: &str = "SELECT x_user_id || ' ' || to_char(wanted_from AT TIME ZONE 'UTC', 'MM-DD HH24') || ' ' ||
    to_char(wanted_until AT TIME ZONE 'UTC', 'MM-DD HH24') || ' ' || coalesce(newest_entry_id, '-') || ' ' || failures
    FROM public.x_timeline_targets ORDER BY x_user_id";

#[tokio::test]
async fn demand_registration_moves_the_window_and_keeps_collection_progress() {
    let fx = Fixture::new().await;
    let users = ["1001".to_owned(), "1002".to_owned()];
    let registered = fx
        .store
        .want_x_timelines(&users, utc("2026-11-02", 0), utc("2026-11-10", 2))
        .await
        .expect("register");
    assert_eq!(registered, 2);
    fx.exec(
        "UPDATE public.x_timeline_targets SET newest_entry_id = '77', failures = 3,
            due_at = now() + interval '1 hour' WHERE x_user_id = '1001'",
        &[],
    )
    .await;

    fx.store
        .want_x_timelines(&users[..1], utc("2026-11-03", 0), utc("2026-11-11", 2))
        .await
        .expect("register again");

    assert_eq!(
        fx.texts(TARGETS).await,
        ["1001 11-03 00 11-11 02 77 3", "1002 11-02 00 11-10 02 - 0"]
    );
    assert_eq!(
        fx.texts(
            "SELECT x_user_id FROM public.x_timeline_targets WHERE due_at <= now() ORDER BY x_user_id"
        )
        .await,
        ["1002"]
    );
}

#[tokio::test]
async fn demand_registration_refuses_a_malformed_account() {
    let fx = Fixture::new().await;
    let users = ["member".to_owned()];
    let refused = fx
        .store
        .want_x_timelines(&users, utc("2026-11-02", 0), utc("2026-11-10", 2))
        .await;
    assert!(refused.is_err());
    assert_eq!(fx.texts(TARGETS).await, Vec::<String>::new());
}

#[tokio::test]
async fn a_collected_timeline_returns_the_window_newest_first_with_its_coverage() {
    let fx = Fixture::new().await;
    let posts = [
        post("9", USER, "2026-11-09", 3),
        post("100", USER, "2026-11-10", 5),
        post("99", USER, "2026-11-10", 5),
        post("7", USER, "2026-11-08", 23),
    ];
    let (collected, covered) = (utc("2026-11-10", 6), utc("2026-11-02", 0));
    fixture::collect(fx.admin(), USER, collected, covered, &posts).await;
    fixture::collect(
        fx.admin(),
        "1002",
        collected,
        covered,
        &[post("500", "1002", "2026-11-10", 4)],
    )
    .await;

    let timeline = fx
        .store
        .x_timeline(USER, utc("2026-11-09", 3))
        .await
        .expect("timeline");

    let [earliest, larger, smaller, _] = posts;
    assert_eq!(
        timeline,
        Some(XTimeline {
            collected_at: collected,
            covered_from: covered,
            posts: vec![larger, smaller, earliest],
        })
    );
}

#[tokio::test]
async fn a_timeline_that_was_never_collected_is_absent() {
    let fx = Fixture::new().await;
    let users = [USER.to_owned()];
    fx.store
        .want_x_timelines(&users, utc("2026-11-02", 0), utc("2026-11-10", 2))
        .await
        .expect("register");

    let since = utc("2026-11-02", 0);
    assert_eq!(
        fx.store.x_timeline(USER, since).await.expect("wanted"),
        None
    );
    assert_eq!(
        fx.store.x_timeline("1002", since).await.expect("unknown"),
        None
    );
}

#[tokio::test]
async fn a_post_stored_under_another_schema_version_refuses_the_whole_read() {
    let fx = Fixture::new().await;
    let posts = [post("9", USER, "2026-11-09", 3)];
    fixture::collect(
        fx.admin(),
        USER,
        utc("2026-11-10", 6),
        utc("2026-11-02", 0),
        &posts,
    )
    .await;
    fx.exec(
        "ALTER TABLE public.x_timeline_posts DROP CONSTRAINT x_timeline_posts_schema_version_check",
        &[],
    )
    .await;
    fx.exec("UPDATE public.x_timeline_posts SET schema_version = 2", &[])
        .await;

    let read = fx.store.x_timeline(USER, utc("2026-11-02", 0)).await;

    assert_matches!(
        read,
        Err(Error::Corrupt { what: "X timeline post schema version", value }) if value == "2"
    );
}
