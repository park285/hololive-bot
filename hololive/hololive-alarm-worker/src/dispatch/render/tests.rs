use std::sync::atomic::Ordering;

use hololive_dbtest::TestDatabase;
use hololive_shared::contracts::alarm::CelebrationKind;
use hololive_shared::iris::Prepared;
use hololive_shared::messagestrings;
use hololive_shared::postgres::{Json, Pool, Querier, Statement};
use serde::Deserialize;
use serde_json::json;

use super::{Error, Renderer, Strings, Variants, grade_message, group_minutes, valid_video_id};
use crate::dispatch::payload::{Broadcast, Celebration, Event, EventGrade, Outcome, Region};

const ROLE: &str = "hololive_alarm_worker";
const VECTORS: &str = include_str!("testdata/go_vectors.json");
const INSERT_MEMBER: Statement = Statement::asset(
    "INSERT INTO members (id, slug, channel_id, english_name, japanese_name, korean_name, short_korean_name, aliases, org, sync_source)
     VALUES ($1, $2, $3, $4, $5, $6, $7, $8, 'Independents', 'manual')",
);
const DROP_STRING: Statement = Statement::asset(
    "DELETE FROM message_strings WHERE namespace = 'misc' AND key = 'alarm_no_title'",
);

#[derive(Deserialize)]
struct Member {
    id: i32,
    slug: String,
    channel_id: String,
    english_name: String,
    japanese_name: Option<String>,
    korean_name: Option<String>,
    short_korean_name: Option<String>,
    aliases_ko: Vec<String>,
    aliases_ja: Vec<String>,
}

#[derive(Deserialize)]
struct Case {
    name: String,
    short_link_origin: String,
    payloads: Vec<String>,
    text: String,
    richtext: String,
    missing_names: u64,
}

#[derive(Deserialize)]
struct Vectors {
    members: Vec<Member>,
    cases: Vec<Case>,
}

fn vectors() -> Vectors {
    serde_json::from_str(VECTORS).expect("go vectors")
}

async fn seed(db: &TestDatabase, members: &[Member]) {
    let lease = db.pool().acquire().await.expect("admin lease");
    for member in members {
        let aliases = json!({"ko": member.aliases_ko, "ja": member.aliases_ja});
        lease
            .execute(
                &INSERT_MEMBER,
                &[
                    &member.id,
                    &member.slug,
                    &member.channel_id,
                    &member.english_name,
                    &member.japanese_name,
                    &member.korean_name,
                    &member.short_korean_name,
                    &Json(&aliases),
                ],
            )
            .await
            .unwrap_or_else(|error| panic!("insert member {}: {error}", member.slug));
    }
}

async fn render_case(pool: &Pool, case: &Case) -> (Variants, u64) {
    let origin = Some(case.short_link_origin.clone()).filter(|origin| !origin.is_empty());
    let renderer = Renderer::load(pool.clone(), origin)
        .await
        .expect("renderer");
    let events: Vec<Event> = case
        .payloads
        .iter()
        .map(|payload| {
            Event::decode(payload.as_bytes())
                .unwrap_or_else(|error| panic!("{} decode: {error}", case.name))
        })
        .collect();
    let refs: Vec<&Event> = events.iter().collect();
    let mut members = renderer.members();
    let variants = renderer
        .render(&refs, &mut members)
        .await
        .unwrap_or_else(|error| panic!("{} render: {error}", case.name));
    (variants, renderer.missing_names.load(Ordering::Relaxed))
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn kakao_bodies_match_the_go_renderer_byte_for_byte() {
    let vectors = vectors();
    let db = TestDatabase::with_unlisted_migrations().await;
    seed(&db, &vectors.members).await;
    let pool = db.open_role_pool(ROLE).await;
    for case in &vectors.cases {
        let (variants, missing) = render_case(&pool, case).await;
        let text = Prepared::new(false, &variants.plain, &variants.rich_text);
        let rich = Prepared::new(true, &variants.plain, &variants.rich_text);
        assert_eq!(text.body, case.text, "{} text route", case.name);
        assert_eq!(rich.body, case.richtext, "{} richtext route", case.name);
        assert_eq!(missing, case.missing_names, "{} missing names", case.name);
    }
}

#[test]
fn stored_go_payloads_decode_to_the_same_canonical_bytes() {
    for case in vectors().cases {
        for payload in &case.payloads {
            let event = Event::decode(payload.as_bytes()).expect("decode go payload");
            assert_eq!(
                String::from_utf8(event.payload().json).expect("utf-8 payload"),
                *payload,
                "{}",
                case.name
            );
        }
    }
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_missing_message_string_refuses_to_load() {
    let db = TestDatabase::with_unlisted_migrations().await;
    db.pool()
        .acquire()
        .await
        .expect("admin lease")
        .execute(&DROP_STRING, &[])
        .await
        .expect("drop message string");
    let error = Strings::load(&db.open_role_pool(ROLE).await)
        .await
        .expect_err("missing misc/alarm_no_title");
    assert!(
        matches!(&error, Error::Strings(messagestrings::Error::Missing(missing)) if missing == &["misc/alarm_no_title"]),
        "{error}"
    );
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn anniversaries_without_years_are_not_rendered() {
    let db = TestDatabase::with_unlisted_migrations().await;
    let renderer = Renderer::load(db.open_role_pool(ROLE).await, None)
        .await
        .expect("renderer");
    let event = Event::Celebration(Celebration {
        kind: CelebrationKind::Anniversary,
        member_id: 1,
        member_name: "x".to_owned(),
        channel_id: "UCx".to_owned(),
        photo: String::new(),
        ordinal: 1,
        years: 0,
        date: "2030-01-01".to_owned(),
    });
    let error = renderer
        .render(&[&event], &mut renderer.members())
        .await
        .expect_err("zero years");
    assert!(matches!(error, Error::Anniversary(0)), "{error}");
}

#[test]
fn event_grade_messages_follow_the_go_wording() {
    let grade = |region, score, outcome| {
        grade_message(&EventGrade {
            request_id: 1,
            region,
            score,
            outcome,
        })
    };
    assert_eq!(
        grade(Region::Jp, 12345, Outcome::Top(10)),
        "JP 이벤트 · 제출 점수 12345점: Top 10"
    );
    assert_eq!(
        grade(Region::Us, 500, Outcome::Outside),
        "US 이벤트 · 제출 점수 500점: 순위권 밖"
    );
    assert_eq!(
        grade(Region::As, 7, Outcome::Boundary),
        "경계 동점—점수만으로 확정 불가."
    );
    assert_eq!(
        grade(Region::As, 42, Outcome::Unavailable),
        "Global 이벤트 · 제출 점수 42점: 공개 후 24시간 동안 최종 등급 컷을 확인할 수 없었습니다."
    );
}

type Lead = (&'static [i64], i64);

#[test]
fn group_minutes_keep_the_smallest_non_negative_lead() {
    let broadcast = |minutes_until| Broadcast {
        minutes_until,
        ..Broadcast::default()
    };
    let cases: [Lead; 5] = [
        (&[], 0),
        (&[5, 3, 5], 3),
        (&[-1, 4], 4),
        (&[5, -1], 5),
        (&[0, 7], 0),
    ];
    for (leads, want) in cases {
        let broadcasts: Vec<Broadcast> = leads.iter().copied().map(broadcast).collect();
        let refs: Vec<&Broadcast> = broadcasts.iter().collect();
        assert_eq!(group_minutes(&refs), want, "{leads:?}");
    }
}

#[test]
fn short_links_accept_only_eleven_character_video_ids() {
    for (video, valid) in [
        ("dQw4w9WgXcQ", true),
        ("a-b_c-d_e-f", true),
        ("short", false),
        ("dQw4w9WgXcQQ", false),
        ("dQw4w9WgXc!", false),
    ] {
        assert_eq!(valid_video_id(video), valid, "{video}");
    }
}
