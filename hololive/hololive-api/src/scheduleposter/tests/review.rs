use super::fixture::{Fixture, SOPHIA, candidate, date, posted, utc, week};
use crate::scheduleposter::{
    AutoConfirm, ChangeTarget, CommunityScan, Error, Image, ImageType, ManualUpload,
    ReviewRequestReason, ReviewStatus, Reviewer, RowsStatus, Summary, ThumbnailCandidate,
};

#[tokio::test]
async fn duplicate_candidates_are_ignored_and_counted_for_review() {
    let fx = Fixture::new().await;
    assert_eq!(
        fx.insert(&[candidate(101, posted()), candidate(102, posted())], false)
            .await,
        2
    );
    assert_eq!(fx.insert(&[candidate(101, posted())], false).await, 0);
    let summary = fx.store.summary().await.expect("summary");
    assert_eq!(
        summary,
        Summary {
            pending_count: 2,
            latest_candidate_id: Some(102)
        }
    );
    let poster = fx.store.get(101).await.expect("get");
    assert_eq!(poster.review_status, ReviewStatus::Pending);
    assert_eq!(poster.candidate, candidate(101, posted()));
    assert!(matches!(fx.store.get(999).await, Err(Error::NotFound)));
}

#[tokio::test]
async fn confirm_checks_revision_week_and_state() {
    let fx = Fixture::new().await;
    fx.insert(&[candidate(101, posted())], false).await;
    let revision = fx.store.get(101).await.expect("get").revision;
    let this_week = week("2026-11-09", "2026-11-15");
    let confirm = |id, revision, week| fx.store.confirm(id, revision, week);

    assert!(matches!(
        confirm(101, revision + 1, this_week).await,
        Err(Error::RevisionConflict)
    ));
    assert!(matches!(
        confirm(101, revision, week("2026-12-01", "2026-12-07")).await,
        Err(Error::InvalidWeek)
    ));
    assert!(matches!(
        confirm(999, 1, this_week).await,
        Err(Error::NotFound)
    ));
    let confirmed = confirm(101, revision, this_week).await.expect("confirm");
    let poster = fx.store.get(101).await.expect("get");
    assert_eq!(poster.revision, confirmed);
    assert_eq!(poster.review_status, ReviewStatus::Confirmed);
    assert_eq!(poster.reviewed_by, Some(Reviewer::Admin));
    assert_eq!(poster.week, Some(this_week));
    assert_eq!(poster.rows_status, RowsStatus::Pending);
    assert_eq!(fx.pending(101, "2026-11-09").await.week, this_week);
    assert!(matches!(
        confirm(101, confirmed, this_week).await,
        Err(Error::InvalidState)
    ));
    assert!(matches!(
        confirm(101, confirmed, week("2026-12-01", "2026-12-07")).await,
        Err(Error::InvalidState)
    ));
}

#[tokio::test]
async fn update_week_moves_a_confirmed_week_and_announces_the_channel() {
    let fx = Fixture::new().await;
    let revision = fx.confirm_101().await;
    let next = week("2026-11-16", "2026-11-22");
    fx.take_targets();

    assert!(matches!(
        fx.store.update_week(101, revision + 1, next).await,
        Err(Error::RevisionConflict)
    ));
    assert!(matches!(
        fx.store
            .update_week(101, revision, week("2026-11-23", "2026-11-29"))
            .await,
        Err(Error::InvalidWeek)
    ));
    assert!(matches!(
        fx.store.update_week(102, 1, next).await,
        Err(Error::InvalidState)
    ));
    assert!(matches!(
        fx.store.update_week(999, 1, next).await,
        Err(Error::NotFound)
    ));
    assert_eq!(fx.take_targets(), []);

    let updated = fx
        .store
        .update_week(101, revision, next)
        .await
        .expect("update week");
    assert_eq!(updated, revision + 1);
    assert_eq!(
        fx.take_targets(),
        [ChangeTarget::Channel(SOPHIA.to_owned())]
    );
    assert_eq!(fx.pending(101, "2026-11-16").await.week, next);
}

#[tokio::test]
async fn auto_confirm_expires_duplicates_skips_overlaps_and_allows_shared_week_boundary() {
    let fx = Fixture::new().await;
    fx.insert(&[candidate(101, posted())], false).await;
    fx.confirm(101, "2026-11-09", "2026-11-15").await;
    let (early, late) = (utc("2026-11-08", 3), utc("2026-11-15", 3));
    fx.insert(
        &[
            candidate(103, early),
            candidate(104, late),
            candidate(105, late),
        ],
        true,
    )
    .await;
    let store = &fx.store;
    let auto = |id, week| async move {
        let revision = store.get(id).await.expect("get").revision;
        store
            .auto_confirm(id, revision, week)
            .await
            .expect("auto confirm")
    };

    let expired = auto(103, week("2026-11-09", "2026-11-15")).await;
    assert!(matches!(expired, AutoConfirm::Expired { .. }));
    assert_eq!(
        fx.store.get(103).await.expect("get").review_status,
        ReviewStatus::Expired
    );
    assert_eq!(
        auto(104, week("2026-11-12", "2026-11-18")).await,
        AutoConfirm::Overlapping
    );
    assert_eq!(
        fx.store.get(104).await.expect("get").review_status,
        ReviewStatus::Pending
    );
    assert!(matches!(
        auto(105, week("2026-11-15", "2026-11-21")).await,
        AutoConfirm::Confirmed { .. }
    ));
    let poster = fx.store.get(105).await.expect("get");
    assert_eq!(
        (poster.review_status, poster.reviewed_by),
        (ReviewStatus::Confirmed, Some(Reviewer::Auto))
    );
}

#[tokio::test]
async fn automatic_review_stops_once_a_human_review_is_requested() {
    let fx = Fixture::new().await;
    fx.insert(&[candidate(101, posted()), candidate(102, posted())], true)
        .await;
    assert_eq!(fx.store.summary().await.expect("summary").pending_count, 0);
    assert!(
        fx.store
            .request_review(101, ReviewRequestReason::Uncertain)
            .await
            .expect("request")
    );
    assert!(
        !fx.store
            .request_review(101, ReviewRequestReason::Stale)
            .await
            .expect("again")
    );
    let poster = fx.store.get(101).await.expect("get");
    assert_eq!(
        poster.review_request_reason,
        Some(ReviewRequestReason::Uncertain)
    );
    let revision = poster.revision;
    assert!(matches!(
        fx.store.auto_reject(101, revision).await,
        Err(Error::InvalidState)
    ));

    let revision = fx.store.get(102).await.expect("get").revision;
    let rejected = fx
        .store
        .auto_reject(102, revision)
        .await
        .expect("auto reject");
    let poster = fx.store.get(102).await.expect("get");
    assert_eq!(
        (poster.revision, poster.review_status),
        (rejected, ReviewStatus::Rejected)
    );
    assert_eq!(poster.reviewed_by, Some(Reviewer::Auto));
    assert_eq!(fx.take_targets(), []);
}

#[tokio::test]
async fn hand_over_expire_and_purge_follow_creation_time() {
    let fx = Fixture::new().await;
    fx.insert(&[candidate(101, posted()), candidate(102, posted())], true)
        .await;
    let future = time::OffsetDateTime::now_utc() + time::Duration::hours(1);
    let reason = ReviewRequestReason::AutoReviewOff;
    assert_eq!(
        fx.store
            .hand_over_unreviewed(future, reason)
            .await
            .expect("hand over"),
        2
    );
    assert_eq!(
        fx.store
            .hand_over_unreviewed(future, reason)
            .await
            .expect("again"),
        0
    );
    assert_eq!(
        fx.store.purge(date("2099-01-01"), 10).await.expect("purge"),
        0
    );
    assert_eq!(fx.store.expire_pending(future).await.expect("expire"), 2);
    assert_eq!(
        fx.store
            .list(ReviewStatus::Expired, 10)
            .await
            .expect("list")
            .len(),
        2
    );
    assert_eq!(
        fx.store.purge(date("2099-01-01"), 1).await.expect("purge"),
        1
    );
    assert_eq!(
        fx.store
            .list(ReviewStatus::Expired, 10)
            .await
            .expect("list")
            .len(),
        1
    );
}

#[tokio::test]
async fn reject_hides_the_week_and_announces_the_channel() {
    let fx = Fixture::new().await;
    let revision = fx.confirm_101().await;
    assert!(fx.record(101, "2026-11-09", "잡담").await);
    fx.take_targets();
    let rejected = fx.store.reject(101, revision).await.expect("reject");
    assert_eq!(fx.store.get(101).await.expect("get").rows_count, 0);
    assert_eq!(fx.store.get(101).await.expect("get").revision, rejected);
    assert_eq!(
        fx.take_targets(),
        [ChangeTarget::Channel(SOPHIA.to_owned())]
    );
    let listed = fx
        .store
        .list_week(date("2026-11-09"), 10)
        .await
        .expect("list week");
    assert!(
        listed
            .iter()
            .all(|poster| poster.review_status != ReviewStatus::Confirmed)
    );
}

#[tokio::test]
async fn manual_uploads_are_idempotent_per_member_and_image() {
    let fx = Fixture::new().await;
    let image = Image {
        mime: ImageType::Png,
        data: b"\x89PNG\r\n\x1a\nposter".to_vec(),
    };
    let upload = |channel: &str| ManualUpload {
        channel_id: channel.to_owned(),
        post_url: "https://x.com/i/status/9".to_owned(),
        image: image.clone(),
    };
    assert!(matches!(
        fx.store.insert_manual(&upload("UC_unknown")).await,
        Err(Error::UnknownMember)
    ));
    let (id, created) = fx
        .store
        .insert_manual(&upload(SOPHIA))
        .await
        .expect("manual");
    assert!(created);
    assert_eq!(
        fx.store
            .insert_manual(&upload(SOPHIA))
            .await
            .expect("again"),
        (id, false)
    );
    assert_eq!(fx.store.image(id).await.expect("image"), Some(image));
}

#[tokio::test]
async fn images_are_saved_once_and_missing_posters_are_not_found() {
    let fx = Fixture::new().await;
    fx.insert(&[candidate(101, posted())], false).await;
    assert_eq!(fx.store.image(101).await.expect("image"), None);
    let jpeg = |tail: &[u8]| Image {
        mime: ImageType::Jpeg,
        data: [b"\xff\xd8\xff".as_slice(), tail].concat(),
    };
    fx.store.save_image(101, &jpeg(b"a")).await.expect("save");
    fx.store
        .save_image(101, &jpeg(b"b"))
        .await
        .expect("save again");
    assert_eq!(fx.store.image(101).await.expect("image"), Some(jpeg(b"a")));
    assert!(matches!(fx.store.image(999).await, Err(Error::NotFound)));
}

#[tokio::test]
async fn community_candidates_need_channels() {
    let fx = Fixture::new().await;
    let scan = CommunityScan {
        channel_ids: Vec::new(),
        since: posted(),
        text_pattern: "%".to_owned(),
    };
    assert_eq!(
        fx.store
            .insert_community_candidates(&scan, true)
            .await
            .expect("empty"),
        0
    );
    let scan = CommunityScan {
        channel_ids: vec![SOPHIA.to_owned()],
        ..scan
    };
    assert_eq!(
        fx.store
            .insert_community_candidates(&scan, true)
            .await
            .expect("scan"),
        0
    );
    assert_eq!(
        fx.store
            .insert_thumbnail_candidates(&[], true)
            .await
            .expect("empty"),
        0
    );
}

#[tokio::test]
async fn unreviewed_candidates_list_only_automatic_review_work_newest_first() {
    let fx = Fixture::new().await;
    fx.insert(
        &[
            candidate(101, posted()),
            candidate(102, utc("2026-11-10", 3)),
        ],
        true,
    )
    .await;
    fx.insert(&[candidate(103, utc("2026-11-11", 3))], false)
        .await;
    let listed = fx
        .store
        .unreviewed_candidates(10)
        .await
        .expect("unreviewed");
    let ids: Vec<i64> = listed.iter().map(|item| item.id).collect();
    assert_eq!(ids, [102, 101]);
    assert_eq!(
        (listed[0].image_sha256.as_str(), listed[0].posted_at),
        ("", utc("2026-11-10", 3))
    );
    assert_eq!(
        fx.store
            .unreviewed_candidates(0)
            .await
            .expect("clamped")
            .len(),
        1
    );
}

#[tokio::test]
async fn thumbnail_candidates_are_keyed_by_video_and_image() {
    let fx = Fixture::new().await;
    let thumbnail = ThumbnailCandidate {
        channel_id: SOPHIA.to_owned(),
        video_id: "vid00000001".to_owned(),
        image: Image {
            mime: ImageType::Jpeg,
            data: b"\xff\xd8\xffthumb".to_vec(),
        },
        posted_at: posted(),
    };
    let insert = |auto| {
        fx.store
            .insert_thumbnail_candidates(std::slice::from_ref(&thumbnail), auto)
    };
    assert_eq!(insert(true).await.expect("insert"), 1);
    assert_eq!(insert(true).await.expect("again"), 0);
    let listed = fx
        .store
        .unreviewed_candidates(10)
        .await
        .expect("unreviewed");
    assert_eq!(listed.len(), 1);
    assert_eq!(
        listed[0].image_url,
        "https://i.ytimg.com/vi/vid00000001/maxresdefault.jpg"
    );
    assert_eq!(
        fx.store.image(listed[0].id).await.expect("image"),
        Some(thumbnail.image.clone())
    );
}
