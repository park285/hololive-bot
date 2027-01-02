use super::fixture::{Fixture, SOPHIA, candidate, date, utc};
use crate::scheduleposter::{
    Change, ChangeKind, ChangeTarget, Error, MatchResult, Post, PostAnswer, PostDecision, PostKind,
    PostSources, PostStatus, PublishedSchedule, XPosts,
};
use std::assert_matches;

pub(super) fn post(id: i64, posted_at: time::OffsetDateTime, body: &str) -> Post {
    Post {
        id,
        posted_at,
        body: body.to_owned(),
        status: PostStatus::Unjudged,
        kind: None,
        created_at: posted_at,
        matched: None,
    }
}

pub(super) fn relevant() -> PostDecision {
    PostDecision {
        status: PostStatus::Relevant,
        reason: String::new(),
        answer: Some(PostAnswer {
            schedule_info: 0.9,
            kind: PostKind::Change,
        }),
    }
}

pub(super) fn retitle(post_id: i64, title: &str) -> MatchResult {
    let mut change = Change::new(post_id, 1, ChangeKind::ContentChanged);
    change.slot = 1;
    change.text = "歌枠".to_owned();
    title.clone_into(&mut change.title_ko);
    MatchResult {
        status: PostStatus::Matched,
        reason: String::new(),
        changes: vec![change],
    }
}

pub(super) async fn published_with_post(fx: &Fixture) -> (PublishedSchedule, Post) {
    fx.confirm_101().await;
    assert!(fx.record(101, "2026-11-09", "잡담").await);
    let schedule = fx.published("2026-11-10").await;
    let fresh = post(201, utc("2026-11-10", 3), "告知");
    fx.store.insert_posts(101, &[fresh]).await.expect("insert");
    fx.store
        .record_decision(SOPHIA, 201, &relevant())
        .await
        .expect("decide");
    let pending = fx
        .store
        .pending_posts(&schedule, 10)
        .await
        .expect("pending");
    let read = pending
        .into_iter()
        .find(|post| post.id == 201)
        .expect("post");
    (schedule, read)
}

#[tokio::test]
async fn posts_are_kept_inside_the_poster_window_and_grow_only_by_extension() {
    let fx = Fixture::new().await;
    fx.confirm_101().await;
    let posts = [
        post(201, utc("2026-11-10", 3), "告知"),
        post(202, utc("2026-11-08", 3), "前"),
        post(203, utc("2026-11-15", 16), "後"),
    ];
    assert_eq!(fx.store.insert_posts(101, &posts).await.expect("insert"), 1);
    let longer = post(201, utc("2026-11-10", 3), "告知 追記");
    assert_eq!(
        fx.store.insert_posts(101, &[longer]).await.expect("extend"),
        1
    );
    let other = post(201, utc("2026-11-10", 3), "別の告知です");
    assert_eq!(
        fx.store.insert_posts(101, &[other]).await.expect("replace"),
        0
    );
    assert_eq!(
        fx.texts("SELECT body FROM schedule_poster_posts").await,
        ["告知 追記"]
    );
    let invalid = fx
        .store
        .insert_posts(101, &[post(0, utc("2026-11-10", 3), "x")])
        .await;
    assert_matches!(
        invalid,
        Err(Error::Invalid(message)) if message == "insert schedule poster posts: post 1: id must be positive, got 0",
    );
    assert_eq!(
        fx.store
            .purge_posts(utc("2026-11-11", 0), 10)
            .await
            .expect("purge"),
        1
    );
}

#[tokio::test]
async fn decisions_are_recorded_once_and_only_for_decision_statuses() {
    let fx = Fixture::new().await;
    let (_, read) = published_with_post(&fx).await;
    assert_eq!(
        (read.status, read.kind),
        (PostStatus::Relevant, Some(PostKind::Change))
    );
    assert!(
        !fx.store
            .record_decision(SOPHIA, 201, &relevant())
            .await
            .expect("again")
    );
    let matched = PostDecision {
        status: PostStatus::Matched,
        ..relevant()
    };
    assert_matches!(
        fx.store.record_decision(SOPHIA, 201, &matched).await,
        Err(Error::Invalid(message)) if message == "record schedule poster decision: status \"matched\" is not a decision",
    );
}

#[tokio::test]
async fn a_match_applies_its_changes_queues_a_changed_notice_and_is_fenced_by_the_read() {
    let fx = Fixture::new().await;
    let (schedule, read) = published_with_post(&fx).await;
    fx.take_targets();
    assert!(
        fx.store
            .record_match(&schedule, &read, &retitle(201, "노래"))
            .await
            .expect("match")
    );
    assert_eq!(
        fx.take_targets(),
        [ChangeTarget::Channel(SOPHIA.to_owned())]
    );
    let updated = fx.published("2026-11-10").await;
    assert_eq!(updated.changes.len(), 1);
    let batch = fx
        .store
        .published_schedules(&[SOPHIA, "missing", SOPHIA], date("2026-11-10"))
        .await
        .expect("ordered changes");
    assert_eq!(batch, [Some(updated.clone()), None, Some(updated.clone())]);
    assert_eq!(updated.slots()[0].row.title_ko, "노래");
    assert!(
        !fx.store
            .record_match(&schedule, &read, &retitle(201, "다른"))
            .await
            .expect("stale")
    );
    let notices = fx.texts("SELECT kind || ':' || COALESCE(post_id::text, '-') FROM schedule_poster_notices ORDER BY id").await;
    assert_eq!(notices, ["published:-", "changed:201"]);
    let posts = fx.store.poster_posts(101).await.expect("poster posts");
    assert_eq!(posts.len(), 1);
    assert!(posts[0].current && posts[0].revocable && !posts[0].restorable);
    assert_eq!(posts[0].changes.len(), 1);
    assert_eq!(posts[0].changes[0].title_ko, "노래");
    assert_matches!(fx.store.poster_posts(999).await, Err(Error::NotFound));
}

#[tokio::test]
async fn failed_matches_cannot_carry_changes_and_changes_must_belong_to_the_post() {
    let fx = Fixture::new().await;
    let (schedule, read) = published_with_post(&fx).await;
    let mut failed = retitle(201, "노래");
    failed.status = PostStatus::MatchFailed;
    failed.reason = "unclear".to_owned();
    let err = fx.store.record_match(&schedule, &read, &failed).await;
    assert_matches!(
        err,
        Err(Error::Invalid(m)) if m == "record schedule poster match: failed match cannot carry changes",
    );
    let err = fx
        .store
        .record_match(&schedule, &read, &retitle(202, "노래"))
        .await;
    assert_matches!(
        err,
        Err(Error::Invalid(m)) if m == "record schedule poster match: change 1 belongs to post 202, not 201",
    );
    failed.changes.clear();
    assert!(
        fx.store
            .record_match(&schedule, &read, &failed)
            .await
            .expect("failed match")
    );
    let notices = fx.texts("SELECT kind FROM schedule_poster_notices").await;
    assert_eq!(notices, ["published"]);
}

#[tokio::test]
async fn revoke_drops_changes_and_restore_sends_the_post_back_to_matching() {
    let fx = Fixture::new().await;
    let (schedule, read) = published_with_post(&fx).await;
    assert!(
        fx.store
            .record_match(&schedule, &read, &retitle(201, "노래"))
            .await
            .expect("match")
    );
    fx.store.revoke_post(101, 201).await.expect("revoke");
    assert_eq!(fx.published("2026-11-10").await.changes, []);
    assert_eq!(
        fx.texts("SELECT status FROM schedule_poster_posts").await,
        ["revoked"]
    );
    assert_matches!(
        fx.store.revoke_post(101, 201).await,
        Err(Error::InvalidState)
    );
    fx.store.restore_post(101, 201).await.expect("restore");
    assert_eq!(
        fx.texts("SELECT status FROM schedule_poster_posts").await,
        ["relevant"]
    );
    assert_matches!(
        fx.store.restore_post(101, 201).await,
        Err(Error::InvalidState)
    );
    assert_matches!(fx.store.revoke_post(101, 999).await, Err(Error::NotFound));
    assert_matches!(
        fx.store.revoke_post(102, 201).await,
        Err(Error::InvalidState)
    );
    assert_matches!(fx.store.revoke_post(999, 201).await, Err(Error::NotFound));
}

#[tokio::test]
async fn request_rows_reschedules_only_finished_extractions_of_current_weeks() {
    let fx = Fixture::new().await;
    fx.insert(&[candidate(101, utc("2099-11-09", 3))], false)
        .await;
    let revision = fx.confirm(101, "2099-11-09", "2099-11-15").await;
    assert_matches!(
        fx.store.request_rows(101, revision).await,
        Err(Error::InvalidState)
    );
    assert!(fx.record(101, "2099-11-09", "잡담").await);
    assert_matches!(
        fx.store.request_rows(101, revision + 1).await,
        Err(Error::RevisionConflict)
    );
    assert_eq!(
        fx.store
            .request_rows(101, revision)
            .await
            .expect("request rows"),
        revision
    );
    assert_eq!(fx.pending(101, "2099-11-09").await.id, 101);
    assert_matches!(fx.store.request_rows(999, 1).await, Err(Error::NotFound));
    assert_eq!(
        fx.store
            .pending_rows(date("2099-11-16"), 10)
            .await
            .expect("pending"),
        []
    );
}

#[tokio::test]
async fn official_and_judged_posts_remain_selectable_behind_held_unjudged_x_posts() {
    let fx = Fixture::new().await;
    let (schedule, _) = published_with_post(&fx).await;
    let mut posts: Vec<Post> = (300..330)
        .map(|id| post(id, utc("2026-11-10", 4), "X change"))
        .collect();
    posts.push(post(
        999,
        utc("2026-11-10", 5),
        &format!(
            "{}https://www.youtube.com/watch?v=abcdefghijk",
            crate::scheduleposter::OFFICIAL_POST_HEAD
        ),
    ));
    fx.store
        .insert_posts(101, &posts)
        .await
        .expect("insert posts");
    let regular = fx
        .store
        .pending_posts(&schedule, 20)
        .await
        .expect("regular batch");
    assert!(!regular.iter().any(|post| post.id == 999));
    let sources = PostSources {
        x: XPosts::Judged,
        include_weekly: false,
    };
    let held: Vec<_> = fx
        .store
        .pending_posts_filtered(&schedule, 20, sources)
        .await
        .expect("held batch")
        .iter()
        .map(|post| (post.id, post.status))
        .collect();
    assert_eq!(
        held,
        [(201, PostStatus::Relevant), (999, PostStatus::Unjudged)]
    );
}

#[tokio::test]
async fn note_only_content_change_updates_card_without_queuing_a_changed_notice() {
    let fx = Fixture::new().await;
    let (schedule, read) = published_with_post(&fx).await;
    let mut note_only = retitle(201, "잡담");
    note_only.changes[0].note_ko = "늦참 가능".to_owned();
    assert!(
        fx.store
            .record_match(&schedule, &read, &note_only)
            .await
            .expect("match")
    );
    let updated = fx.published("2026-11-10").await;
    assert_eq!(updated.slots()[0].row.note_ko, "늦참 가능");
    assert_eq!(
        fx.texts("SELECT kind FROM schedule_poster_notices ORDER BY id")
            .await,
        ["published"]
    );

    let second = post(202, utc("2026-11-10", 4), "제목 변경");
    fx.store.insert_posts(101, &[second]).await.expect("insert");
    fx.store
        .record_decision(SOPHIA, 202, &relevant())
        .await
        .expect("decide");
    let pending = fx.store.pending_posts(&updated, 10).await.expect("pending");
    let second_read = pending
        .into_iter()
        .find(|post| post.id == 202)
        .expect("post 202");
    assert!(
        fx.store
            .record_match(&updated, &second_read, &retitle(202, "노래"))
            .await
            .expect("second match")
    );
    assert_eq!(
        fx.texts("SELECT kind || ':' || COALESCE(post_id::text, '-') FROM schedule_poster_notices ORDER BY id").await,
        ["published:-", "changed:202"]
    );
}
