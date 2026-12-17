use hololive_shared::postgres::{Error, Lease, Querier, Statement};

use super::{lease, violates};
use crate::TestDatabase;

type Translation<'a> = (&'a str, Option<&'a [u8]>, Option<&'a str>);
type Inputs<'a> = (Option<&'a [u8]>, Option<Vec<String>>, Option<String>);
type SourceShape = (&'static str, &'static str, &'static str);
type ThumbnailShape = (
    &'static str,
    &'static str,
    &'static str,
    Option<&'static str>,
);

const INSERT_X: Statement = Statement::asset(
    "INSERT INTO schedule_posters (id, channel_id, x_user_id, post_url, image_url, posted_at, text_excerpt)
     VALUES ($1, 'UCROQtXcp2loQEmvpe5rhJzQ', '1', 'https://x.com/i/status/1', 'https://pbs.twimg.com/media/a.jpg', now(), '')",
);
const STORE_IMAGE: Statement = Statement::asset(
    "UPDATE schedule_posters SET image_data = '\x01'::bytea, image_mime = $1 WHERE id = 1",
);
const INSERT_TRANSLATION: Statement = Statement::asset(
    "INSERT INTO schedule_posters (id, channel_id, x_user_id, post_url, image_url, posted_at, text_excerpt,
        review_status, week_start, week_end, translation_status, translated_image, translated_mime, translated_at)
     VALUES ($1, 'UCROQtXcp2loQEmvpe5rhJzQ', '1', 'https://x.com/i/status/1', 'https://pbs.twimg.com/media/a.jpg',
        now(), '', 'confirmed', '2026-11-09', '2026-11-15', $2, $3, $4, CASE WHEN $3::bytea IS NULL THEN NULL ELSE now() END)",
);
const INSERT_INPUTS: Statement = Statement::asset(
    "INSERT INTO schedule_posters (id, channel_id, x_user_id, post_url, image_url, posted_at, text_excerpt,
        translation_inputs_sha256, source_transcript, translation_table)
     VALUES ($1, 'UCROQtXcp2loQEmvpe5rhJzQ', '1', 'https://x.com/i/status/1', 'https://pbs.twimg.com/media/a.jpg', now(), '', $2, $3, $4)",
);
const INSERT_SOURCE: Statement = Statement::asset(
    "INSERT INTO schedule_posters (id, source, channel_id, x_user_id, post_url, image_url, posted_at, text_excerpt)
     VALUES ($1, $2, 'UC8eitCE9Z6EwUCs-VUi1blg', $3, $4, $5, now(), '')",
);
const INSERT_THUMBNAIL: Statement = Statement::asset(
    "INSERT INTO schedule_posters (id, source, channel_id, x_user_id, post_url, image_url, image_sha256, posted_at, text_excerpt)
     VALUES ($1, $2, 'UC8eitCE9Z6EwUCs-VUi1blg', '', $3, $4, $5, now(), '')",
);
const MEMO_ROWS: Statement =
    Statement::asset("SELECT count(*), min(revision) FROM schedule_poster_translation_memo");
const INSERT_REVIEWS: &str = "INSERT INTO schedule_posters (id, channel_id, x_user_id, post_url, image_url, posted_at, text_excerpt,
        review_status, week_start, week_end, review_requested_at)
     VALUES (1, 'UCROQtXcp2loQEmvpe5rhJzQ', '1', 'https://x.com/i/status/1', 'https://pbs.twimg.com/media/a.jpg', now(), '',
             'confirmed', '2026-11-09', '2026-11-15', now()),
            (3, 'UCROQtXcp2loQEmvpe5rhJzQ', '1', 'https://x.com/i/status/3', 'https://pbs.twimg.com/media/c.jpg', now(), '',
             'pending_review', NULL, NULL, NULL)";
const FRESH_REQUEST: Statement = Statement::asset(
    "SELECT review_requested_at > clock_timestamp() - interval '1 minute' FROM schedule_posters WHERE id = 1",
);
const COMMUNITY_IMAGE: &str = "https://yt3.ggpht.com/poster=s0";
const WATCH: &str = "https://www.youtube.com/watch?v=4uuYjSf0rpU";
const THUMBNAIL: &str = "https://i.ytimg.com/vi/4uuYjSf0rpU/maxresdefault.jpg";
const JPEG: &[u8] = &[0xff, 0xd8, 0xff];
const COMMUNITY_POST: &str = "https://www.youtube.com/post/UgkxSchedule";
const HASH: &str = "aaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaa";
const SOURCE_REFUSALS: [SourceShape; 4] = [
    ("x", "1", "https://x.com/i/status/3"),
    ("youtube_community", "1", COMMUNITY_POST),
    (
        "youtube_community",
        "",
        "https://www.youtube.com/post/Ugkx/../a",
    ),
    ("rss", "", COMMUNITY_POST),
];
const THUMBNAIL_REFUSALS: [ThumbnailShape; 5] = [
    ("youtube_thumbnail", WATCH, THUMBNAIL, None),
    (
        "youtube_thumbnail",
        WATCH,
        "https://i.ytimg.com/vi/AAAAAAAAAAA/maxresdefault.jpg",
        Some(HASH),
    ),
    (
        "youtube_thumbnail",
        "https://www.youtube.com/watch?v=4uuYjSf0rpU&t=1",
        THUMBNAIL,
        Some(HASH),
    ),
    ("youtube_thumbnail", WATCH, THUMBNAIL, Some("ABC")),
    (
        "youtube_community",
        COMMUNITY_POST,
        COMMUNITY_IMAGE,
        Some(HASH),
    ),
];

async fn update(lease: &Lease, set: &str, id: i64) -> Result<(), Error> {
    lease
        .batch_execute(&format!(
            "UPDATE schedule_posters SET {set} WHERE id = {id}"
        ))
        .await
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn poster_images_store_bytes_and_a_known_mime_together() {
    let database = TestDatabase::new().await;
    let lease = lease(&database).await;
    lease
        .execute(&INSERT_X, &[&1_i64])
        .await
        .expect("poster without image");
    for set in [
        r"image_data = '\x01'::bytea",
        "image_mime = 'image/jpeg'",
        "image_data = ''::bytea, image_mime = 'image/jpeg'",
        r"image_data = '\x01'::bytea, image_mime = ''",
        r"image_data = '\x01'::bytea, image_mime = 'image/gif'",
    ] {
        violates(
            update(&lease, set, 1).await,
            "chk_schedule_posters_image",
            set,
        );
    }
    for mime in ["image/jpeg", "image/png", "image/webp"] {
        lease
            .execute(&STORE_IMAGE, &[&mime])
            .await
            .unwrap_or_else(|error| panic!("{mime}: {error}"));
    }
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn translated_posters_keep_a_jpeg_exactly_while_a_translation_exists() {
    let accepted: [Translation<'_>; 4] = [
        ("succeeded", Some(JPEG), Some("image/jpeg")),
        ("pending", Some(JPEG), Some("image/jpeg")),
        ("failed", Some(JPEG), Some("image/jpeg")),
        ("pending", None, None),
    ];
    let refused: [(Translation<'_>, &str); 4] = [
        (
            ("succeeded", None, None),
            "chk_schedule_posters_translated_image",
        ),
        (
            ("not_requested", Some(JPEG), Some("image/jpeg")),
            "chk_schedule_posters_translated_image",
        ),
        (
            ("pending", Some(JPEG), None),
            "chk_schedule_posters_translated_image",
        ),
        (
            ("succeeded", Some(JPEG), Some("image/png")),
            "chk_schedule_posters_translated_mime",
        ),
    ];
    let database = TestDatabase::new().await;
    let lease = lease(&database).await;
    for (id, (status, image, mime)) in (1_i64..).zip(accepted) {
        lease
            .execute(&INSERT_TRANSLATION, &[&id, &status, &image, &mime])
            .await
            .unwrap_or_else(|error| panic!("{status} image={}: {error}", image.is_some()));
    }
    for (id, ((status, image, mime), constraint)) in (100_i64..).zip(refused) {
        let result = lease
            .execute(&INSERT_TRANSLATION, &[&id, &status, &image, &mime])
            .await;
        violates(result, constraint, status);
    }
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn translation_inputs_stay_paired_and_bounded() {
    let key = [1_u8; 32];
    let transcript = || Some(vec!["週間スケジュール".to_owned()]);
    let table = || Some("週間スケジュール ⇒ 주간 스케줄".to_owned());
    let accepted: [Inputs<'_>; 2] = [(None, None, None), (Some(&key), transcript(), table())];
    let refused: [Inputs<'_>; 9] = [
        (Some(&key), None, table()),
        (None, transcript(), table()),
        (Some(&key), transcript(), None),
        (None, None, table()),
        (Some(&key[..31]), transcript(), table()),
        (Some(&key), Some(Vec::new()), table()),
        (Some(&key), Some(vec![String::new(); 201]), table()),
        (Some(&key), transcript(), Some(String::new())),
        (Some(&key), transcript(), Some("a".repeat(262_145))),
    ];
    let database = TestDatabase::new().await;
    let lease = lease(&database).await;
    for (id, (digest, lines, glossary)) in (1_i64..).zip(accepted) {
        lease
            .execute(&INSERT_INPUTS, &[&id, &digest, &lines, &glossary])
            .await
            .unwrap_or_else(|error| panic!("inputs {id}: {error}"));
    }
    for (id, (digest, lines, glossary)) in (100_i64..).zip(refused) {
        let result = lease
            .execute(&INSERT_INPUTS, &[&id, &digest, &lines, &glossary])
            .await;
        violates(
            result,
            "chk_schedule_posters_translation_inputs",
            &format!("inputs {id}"),
        );
    }
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn x_and_community_posters_keep_their_console_url_shapes() {
    let database = TestDatabase::new().await;
    let lease = lease(&database).await;
    lease
        .execute(&INSERT_X, &[&1_i64])
        .await
        .expect("x defaults the source");
    lease
        .execute(
            &INSERT_SOURCE,
            &[
                &2_i64,
                &"youtube_community",
                &"",
                &COMMUNITY_POST,
                &COMMUNITY_IMAGE,
            ],
        )
        .await
        .expect("community poster");
    for (id, (source, user, post)) in (10_i64..).zip(SOURCE_REFUSALS) {
        let result = lease
            .execute(
                &INSERT_SOURCE,
                &[&id, &source, &user, &post, &COMMUNITY_IMAGE],
            )
            .await;
        violates(result, "chk_schedule_posters_source", post);
    }
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn thumbnail_posters_name_their_video_and_image_digest() {
    let database = TestDatabase::new().await;
    let lease = lease(&database).await;
    lease
        .execute(
            &INSERT_THUMBNAIL,
            &[
                &20_i64,
                &"youtube_thumbnail",
                &WATCH,
                &THUMBNAIL,
                &Some(HASH),
            ],
        )
        .await
        .expect("thumbnail poster");
    for (id, (source, post, image, digest)) in (30_i64..).zip(THUMBNAIL_REFUSALS) {
        let result = lease
            .execute(&INSERT_THUMBNAIL, &[&id, &source, &post, &image, &digest])
            .await;
        violates(
            result,
            "chk_schedule_posters_source",
            &format!("thumbnail {id}"),
        );
    }
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn the_translation_memo_is_one_bounded_revisioned_row() {
    let database = TestDatabase::new().await;
    let lease = lease(&database).await;
    let row = lease.query_one(&MEMO_ROWS, &[]).await.expect("memo rows");
    assert_eq!((row.get::<_, i64>(0), row.get::<_, i64>(1)), (1, 1));
    for (statement, constraint) in [
        (
            "INSERT INTO schedule_poster_translation_memo (id) VALUES (false)",
            "chk_schedule_poster_translation_memo_single",
        ),
        (
            "UPDATE schedule_poster_translation_memo SET body = repeat('가', 4001)",
            "chk_schedule_poster_translation_memo_body",
        ),
        (
            "UPDATE schedule_poster_translation_memo SET revision = 0",
            "chk_schedule_poster_translation_memo_revision",
        ),
    ] {
        violates(lease.batch_execute(statement).await, constraint, statement);
    }
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn review_requests_name_a_known_reason_and_reviewer() {
    let database = TestDatabase::new().await;
    let lease = lease(&database).await;
    lease
        .batch_execute(INSERT_REVIEWS)
        .await
        .expect("review rows");
    for (id, set, constraint) in [
        (
            3,
            "review_request_reason = 'uncertain'",
            "chk_schedule_posters_review_request_reason",
        ),
        (
            1,
            "review_request_reason = 'unknown'",
            "chk_schedule_posters_review_request_reason",
        ),
        (1, "reviewed_by = 'bot'", "chk_schedule_posters_reviewed_by"),
    ] {
        violates(update(&lease, set, id).await, constraint, set);
    }
    for set in ["review_request_reason = 'stale'", "reviewed_by = 'auto'"] {
        update(&lease, set, 1)
            .await
            .unwrap_or_else(|error| panic!("{set}: {error}"));
    }
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn new_posters_default_to_an_admin_review_request() {
    let database = TestDatabase::new().await;
    let lease = lease(&database).await;
    lease.execute(&INSERT_X, &[&1_i64]).await.expect("poster");
    let fresh: bool = lease
        .query_one(&FRESH_REQUEST, &[])
        .await
        .expect("request time")
        .get(0);
    assert!(fresh, "review_requested_at defaults to the insert time");
    update(&lease, "review_requested_at = NULL", 1)
        .await
        .expect("auto-review rows clear the request");
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn collected_posters_keep_their_text_source_without_stored_images() {
    let database = TestDatabase::new().await;
    let lease = lease(&database).await;
    lease
        .execute(
            &INSERT_SOURCE,
            &[&50_i64, &"collected", &"", &"수집 일정", &""],
        )
        .await
        .expect("collected poster");
    violates(
        update(
            &lease,
            r"image_data = '\x01'::bytea, image_mime = 'image/jpeg'",
            50,
        )
        .await,
        "chk_schedule_posters_source",
        "collected image_data",
    );
    for (id, (user, post, image, digest)) in (60_i64..).zip([
        ("1", "수집 일정", "", None),
        ("", "", "", None),
        ("", " 수집 일정", "", None),
        ("", "수집\n일정", "", None),
        ("", "수집 일정", COMMUNITY_IMAGE, None),
        ("", "수집 일정", "", Some(HASH)),
    ]) {
        let statement = Statement::asset(
            "INSERT INTO schedule_posters (id, source, channel_id, x_user_id, post_url, image_url, image_sha256, posted_at, text_excerpt)
             VALUES ($1, 'collected', 'UC8eitCE9Z6EwUCs-VUi1blg', $2, $3, $4, $5, now(), '')",
        );
        let result = lease
            .execute(&statement, &[&id, &user, &post, &image, &digest])
            .await;
        violates(
            result,
            "chk_schedule_posters_source",
            &format!("collected {id}"),
        );
    }
}
