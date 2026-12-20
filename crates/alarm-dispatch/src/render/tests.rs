use std::sync::atomic::Ordering;

use hololive_alarm_core::payload::{
    Broadcast, Celebration, Channel, Event, EventGrade, Outcome, Region, Stream, XSpace,
};
use hololive_db::postgres::{Json, Pool, Querier, Statement};
use hololive_dbtest::TestDatabase;
use hololive_model::contracts::alarm::CelebrationKind;
use hololive_shared::rfc3339::Timestamp;
use hololive_store::iris::Prepared;
use hololive_store::messagestrings;
use serde_json::{Value, json};

use super::{Error, Renderer, Variants, grade_message, group_channel, group_minutes};

const ROLE: &str = "hololive_alarm_worker";
const INSERT_MEMBER: Statement = Statement::asset(
    "INSERT INTO members (id, slug, channel_id, english_name, japanese_name, korean_name, short_korean_name, aliases, org, sync_source)
     VALUES ($1, $2, $3, $4, $5, $6, $7, $8, 'Independents', 'manual')",
);
const DROP_STRING: Statement = Statement::asset(
    "DELETE FROM message_strings WHERE namespace = 'misc' AND key = 'alarm_no_title'",
);

struct MemberSeed {
    id: i32,
    slug: &'static str,
    channel_id: &'static str,
    english_name: &'static str,
    korean_name: Option<&'static str>,
    short_korean_name: Option<&'static str>,
    aliases_ko: &'static [&'static str],
}

const MEMBERS: [MemberSeed; 6] = [
    MemberSeed {
        id: 990_001,
        slug: "vector-aki",
        channel_id: "UCvectorAki000000000001",
        english_name: "Vector Aki",
        korean_name: Some("벡터 아키"),
        short_korean_name: Some("아키"),
        aliases_ko: &["아키짱"],
    },
    MemberSeed {
        id: 990_002,
        slug: "vector-bo",
        channel_id: "UCvectorBo0000000000002",
        english_name: "Vector Bo",
        korean_name: Some("벡터 보"),
        short_korean_name: None,
        aliases_ko: &[],
    },
    MemberSeed {
        id: 990_003,
        slug: "vector-cy",
        channel_id: "UCvectorCy0000000000003",
        english_name: "Vector Cy",
        korean_name: None,
        short_korean_name: None,
        aliases_ko: &[],
    },
    MemberSeed {
        id: 990_005,
        slug: "vector-duo-late",
        channel_id: "UCvectorDup000000000004",
        english_name: "Vector Duo Late",
        korean_name: None,
        short_korean_name: Some("듀오2"),
        aliases_ko: &[],
    },
    MemberSeed {
        id: 990_004,
        slug: "vector-duo",
        channel_id: "UCvectorDup000000000004",
        english_name: "Vector Duo",
        korean_name: None,
        short_korean_name: Some("듀오"),
        aliases_ko: &[],
    },
    MemberSeed {
        id: 990_006,
        slug: "vector-twin-a",
        channel_id: "UCvectorTwA000000000006",
        english_name: "Vector Twin A",
        korean_name: None,
        short_korean_name: Some("쌍둥이A"),
        aliases_ko: &["twin"],
    },
];

async fn seed(db: &TestDatabase) {
    let lease = db.pool().acquire().await.expect("admin lease");
    for member in &MEMBERS {
        let aliases = json!({"ko": member.aliases_ko, "ja": []});
        lease
            .execute(
                &INSERT_MEMBER,
                &[
                    &member.id,
                    &member.slug,
                    &member.channel_id,
                    &member.english_name,
                    &Option::<&str>::None,
                    &member.korean_name,
                    &member.short_korean_name,
                    &Json(&aliases),
                ],
            )
            .await
            .unwrap_or_else(|error| panic!("insert member {}: {error}", member.slug));
    }
}

async fn render_events(pool: &Pool, origin: Option<&str>, events: &[Event]) -> (Variants, u64) {
    render_for(pool, origin, events, false).await
}

async fn render_for(
    pool: &Pool,
    origin: Option<&str>,
    events: &[Event],
    card: bool,
) -> (Variants, u64) {
    let templates = hololive_dbtest::messages::renderer(pool).await;
    let renderer = Renderer::new(pool.clone(), templates, origin.map(str::to_owned));
    let refs: Vec<&Event> = events.iter().collect();
    let mut members = renderer.members();
    let variants = renderer
        .render(&refs, &mut members, card)
        .await
        .expect("render");
    (variants, renderer.missing_names.load(Ordering::Relaxed))
}

async fn card(pool: &Pool, origin: Option<&str>, events: &[Event]) -> Option<Value> {
    let (variants, _) = render_for(pool, origin, events, true).await;
    variants
        .card
        .map(|body| serde_json::from_str(&body).expect("card json"))
}

fn broadcast(channel_id: &str, stream_id: &str, title: &str, minutes_until: i64) -> Broadcast {
    Broadcast {
        channel: Some(Channel {
            id: channel_id.to_owned(),
            ..Channel::default()
        }),
        stream: Some(Stream {
            id: stream_id.to_owned(),
            channel_id: channel_id.to_owned(),
            title: title.to_owned(),
            ..Stream::default()
        }),
        minutes_until,
        ..Broadcast::default()
    }
}

fn broadcast_event(channel_id: &str, stream_id: &str, title: &str, minutes_until: i64) -> Event {
    Event::Broadcast(Box::new(broadcast(
        channel_id,
        stream_id,
        title,
        minutes_until,
    )))
}

fn timestamp(text: &str) -> Timestamp {
    text.parse().expect("timestamp")
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn broadcast_notifications_render_plain_rich_and_fallbacks() {
    let db = TestDatabase::new().await;
    seed(&db).await;
    let pool = db.open_role_pool(ROLE).await;

    let upcoming = broadcast_event(
        "UCvectorAki000000000001",
        "vecAki00001",
        "Morning stream",
        5,
    );
    let (variants, missing) = render_events(&pool, None, &[upcoming]).await;
    assert_eq!(missing, 0);
    assert_eq!(
        Prepared::new(false, &variants.plain, &variants.rich_text).body,
        "⏰ 아키 방송 5분 전\n\u{200b}Morning stream\nhttps://youtube.com/watch?v=vecAki00001"
    );
    assert_eq!(
        Prepared::new(true, &variants.plain, &variants.rich_text).body,
        "⏰ **아키** 방송 5분 전\nMorning stream\nhttps://youtube.com/watch?v=vecAki00001"
    );

    let unknown = broadcast_event("UCunknown00000000000000", "vecUnk00001", "", 0);
    let (variants, missing) = render_events(&pool, None, &[unknown]).await;
    assert_eq!(missing, 1);
    assert!(variants.plain.contains("VTuber"), "{}", variants.plain);

    let no_ko = broadcast_event("UCvectorCy0000000000003", "vecCy000001", "English only", 3);
    let (_, missing) = render_events(&pool, None, &[no_ko]).await;
    assert_eq!(missing, 1);

    let duplicate_lowest = broadcast_event("UCvectorDup000000000004", "vecDup00001", "Dup", 5);
    let (variants, missing) = render_events(&pool, None, &[duplicate_lowest]).await;
    assert_eq!(missing, 0);
    assert!(variants.plain.contains("듀오") && !variants.plain.contains("듀오2"));
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn broadcast_collab_and_group_notifications_shorten_valid_links() {
    let db = TestDatabase::new().await;
    seed(&db).await;
    let pool = db.open_role_pool(ROLE).await;

    let mut collab_item = broadcast("UCvectorAki000000000001", "vecCollab01", "Collab night", 15);
    collab_item
        .stream
        .as_mut()
        .expect("stream")
        .collabo_talent_names = vec![
        "Vector Bo".to_owned(),
        "Unknown Talent".to_owned(),
        "Vector Duo".to_owned(),
    ];
    let (variants, missing) =
        render_events(&pool, None, &[Event::Broadcast(Box::new(collab_item))]).await;
    assert_eq!(missing, 0);
    assert!(
        variants
            .plain
            .contains("콜라보: 벡터 보, Unknown Talent, 듀오"),
        "{}",
        variants.plain
    );

    let mut linked_item = broadcast("UCvectorBo0000000000002", "vecLinked01", "Linked", 5);
    linked_item.stream.as_mut().expect("stream").link =
        "https://youtube.com/watch?v=vecLinked01".to_owned();
    let grouped = vec![
        broadcast_event("UCvectorAki000000000001", "vecShort001", "Short A", 5),
        broadcast_event("UCvectorBo0000000000002", "bad", "Short B", 5),
        Event::Broadcast(Box::new(linked_item)),
    ];
    let (variants, missing) =
        render_events(&pool, Some("https://short.holoshi.com"), &grouped).await;
    assert_eq!(missing, 0);
    assert!(
        variants
            .plain
            .contains("https://short.holoshi.com/l/vecShort001")
            && variants.plain.contains("https://youtube.com/watch?v=bad")
            && variants
                .plain
                .contains("https://short.holoshi.com/l/vecLinked01")
    );
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn x_space_and_event_grade_render_expected_bodies() {
    let db = TestDatabase::new().await;
    seed(&db).await;
    let pool = db.open_role_pool(ROLE).await;

    let space = Event::XSpace(XSpace {
        space_id: "1vOxwdVkzaXJB".to_owned(),
        creator_id: "1234567890".to_owned(),
        channel_id: "UCvectorAki000000000001".to_owned(),
        title: "Space talk".to_owned(),
        started_at: timestamp("2026-08-14T00:00:00Z"),
    });
    let (variants, missing) = render_events(&pool, None, &[space]).await;
    assert_eq!(missing, 0);
    assert_eq!(
        Prepared::new(false, &variants.plain, &variants.rich_text).body,
        "🔴 아키 스페이스 시작\n\u{200b}Space talk\nhttps://x.com/i/spaces/1vOxwdVkzaXJB"
    );
    assert_eq!(
        Prepared::new(true, &variants.plain, &variants.rich_text).body,
        "🔴 **아키** 스페이스 시작\nSpace talk\nhttps://x.com/i/spaces/1vOxwdVkzaXJB"
    );

    let grade = Event::EventGrade(EventGrade {
        request_id: 7,
        region: Region::Jp,
        score: 12_345,
        outcome: Outcome::Top(10),
    });
    let (variants, missing) = render_events(&pool, None, &[grade]).await;
    assert_eq!(missing, 0);
    assert_eq!(variants.plain, "JP 이벤트 · 제출 점수 12345점: Top 10");
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn celebrations_render_birthday_and_anniversary_bodies() {
    let db = TestDatabase::new().await;
    seed(&db).await;
    let pool = db.open_role_pool(ROLE).await;

    let birthday = Event::Celebration(Celebration {
        kind: CelebrationKind::Birthday,
        member_id: 990_001,
        member_name: "아키".to_owned(),
        channel_id: "UCvectorAki000000000001".to_owned(),
        photo: String::new(),
        ordinal: 3,
        years: 0,
        date: "2026-08-14".to_owned(),
    });
    let (variants, missing) = render_events(&pool, None, &[birthday]).await;
    assert_eq!(missing, 0);
    assert_eq!(
        Prepared::new(false, &variants.plain, &variants.rich_text).body,
        "🎂 아키 3번째 생일 축하합니다!\nhttps://youtube.com/channel/UCvectorAki000000000001"
    );

    let anniversary = Event::Celebration(Celebration {
        kind: CelebrationKind::Anniversary,
        member_id: 990_001,
        member_name: "아키".to_owned(),
        channel_id: "UCvectorAki000000000001".to_owned(),
        photo: String::new(),
        ordinal: 0,
        years: 2,
        date: "2026-08-14".to_owned(),
    });
    let (variants, missing) = render_events(&pool, None, &[anniversary]).await;
    assert_eq!(missing, 0);
    assert_eq!(
        Prepared::new(true, &variants.plain, &variants.rich_text).body,
        "🎉 **아키** 데뷔 2주년 축하합니다!\nhttps://youtube.com/channel/UCvectorAki000000000001"
    );
}

#[test]
fn stored_payloads_decode_to_the_same_canonical_bytes() {
    let events = [
        broadcast_event(
            "UCvectorAki000000000001",
            "vecAki00001",
            "Morning stream",
            5,
        ),
        Event::XSpace(XSpace {
            space_id: "1vOxwdVkzaXJB".to_owned(),
            creator_id: "1234567890".to_owned(),
            channel_id: "UCvectorAki000000000001".to_owned(),
            title: "Space talk".to_owned(),
            started_at: timestamp("2026-08-14T00:00:00Z"),
        }),
        Event::Celebration(Celebration {
            kind: CelebrationKind::Birthday,
            member_id: 1,
            member_name: "아키".to_owned(),
            channel_id: "UCvectorAki000000000001".to_owned(),
            photo: String::new(),
            ordinal: 3,
            years: 0,
            date: "2026-08-14".to_owned(),
        }),
        Event::EventGrade(EventGrade {
            request_id: 1,
            region: Region::Jp,
            score: 100,
            outcome: Outcome::Top(10),
        }),
    ];
    for event in &events {
        let encoded = event.payload().json;
        let decoded = Event::decode(&encoded).expect("decode payload");
        assert_eq!(decoded.payload().json, encoded);
    }
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_missing_message_string_refuses_to_load() {
    let db = TestDatabase::new().await;
    db.pool()
        .acquire()
        .await
        .expect("admin lease")
        .execute(&DROP_STRING, &[])
        .await
        .expect("drop message string");
    let pool = db.open_role_pool(ROLE).await;
    let templates = hololive_dbtest::messages::incomplete(&pool).await;
    let renderer = Renderer::new(pool, templates, None);
    let event = broadcast_event("UCtest", "abcdefghijk", "", 1);
    let error = renderer
        .render(&[&event], &mut renderer.members(), false)
        .await
        .expect_err("missing misc/alarm_no_title");
    assert!(
        matches!(&error, Error::Strings(messagestrings::Error::Template(_))),
        "{error}"
    );
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn anniversaries_without_years_are_not_rendered() {
    let db = TestDatabase::new().await;
    let pool = db.open_role_pool(ROLE).await;
    let templates = hololive_dbtest::messages::renderer(&pool).await;
    let renderer = Renderer::new(pool, templates, None);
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
        .render(&[&event], &mut renderer.members(), false)
        .await
        .expect_err("zero years");
    assert!(matches!(error, Error::Anniversary(0)), "{error}");
}

#[test]
fn event_grade_messages_format_every_outcome() {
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

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn official_rooms_get_a_thumbnail_card_that_opens_the_stream() {
    let db = TestDatabase::new().await;
    seed(&db).await;
    let pool = db.open_role_pool(ROLE).await;
    let mut item = broadcast(
        "UCvectorAki000000000001",
        "vecAki00001",
        "【歌枠】Morning  stream",
        5,
    );
    item.stream.as_mut().expect("stream").collabo_talent_names = vec!["Vector Bo".to_owned()];
    let events = [Event::Broadcast(Box::new(item))];

    let (plain_only, _) = render_events(&pool, None, &events).await;
    assert_eq!(plain_only.card, None);

    let output = card(&pool, None, &events).await.expect("card");
    let basic = &output["template"]["outputs"][0]["basicCard"];
    let watch = "https://youtube.com/watch?v=vecAki00001";
    assert_eq!(basic["title"], "⏰ 아키 방송 5분 전");
    assert_eq!(
        basic["description"],
        "【歌枠】Morning stream\n콜라보: 벡터 보"
    );
    assert_eq!(
        basic["thumbnail"]["imageUrl"],
        "https://i.ytimg.com/vi/vecAki00001/hqdefault.jpg"
    );
    assert_eq!(basic["thumbnail"]["link"]["web"], watch);
    assert_eq!(basic["buttons"][0]["action"], "webLink");
    assert_eq!(basic["buttons"][0]["webLinkUrl"], watch);

    let unknown = [broadcast_event("UCvectorAki000000000001", "bad", "x", 5)];
    assert_eq!(card(&pool, None, &unknown).await, None);
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn grouped_official_alarms_list_five_and_link_the_rest() {
    let db = TestDatabase::new().await;
    seed(&db).await;
    let pool = db.open_role_pool(ROLE).await;
    let channels = [
        "UCvectorAki000000000001",
        "UCvectorBo0000000000002",
        "UCvectorTwA000000000006",
    ];
    let events: Vec<Event> = (1..=7)
        .map(|n| {
            broadcast_event(
                channels[n % channels.len()],
                &format!("vecGrp0000{n}"),
                &format!("【雑談】Talk {n}"),
                if n == 7 { 10 } else { 5 },
            )
        })
        .collect();

    let output = card(&pool, Some("https://short.holoshi.com"), &events)
        .await
        .expect("card");
    let list = &output["template"]["outputs"][0]["listCard"];
    assert_eq!(list["header"]["title"], "⏰ 방송 5분 전 · 5+2개");
    let items = list["items"].as_array().expect("items");
    assert_eq!(items.len(), 5);
    assert_eq!(items[0]["title"], "벡터 보");
    assert_eq!(items[0]["description"], "Talk 1");
    assert_eq!(
        items[0]["imageUrl"],
        "https://i.ytimg.com/vi/vecGrp00001/mqdefault.jpg"
    );
    assert_eq!(
        items[0]["link"]["web"],
        "https://youtube.com/watch?v=vecGrp00001"
    );
    let ids: Vec<String> = (1..=7).map(|n| format!("v=vecGrp0000{n}")).collect();
    assert_eq!(list["buttons"][0]["label"], "더보기");
    assert_eq!(
        list["buttons"][0]["webLinkUrl"],
        format!("https://short.holoshi.com/streams?{}", ids.join("&"))
    );

    let few = card(&pool, None, &events[5..]).await.expect("two");
    let few = &few["template"]["outputs"][0]["listCard"];
    assert_eq!(few["items"][1]["description"], "방송 10분 전 · Talk 7");
    assert_eq!(few["buttons"], json!([]));

    assert_eq!(card(&pool, None, &events).await, None);
}

#[test]
fn grouped_notifications_only_use_an_override_shared_by_every_broadcast() {
    let first = broadcast("A", "first", "", 1);
    let same = broadcast("A", "second", "", 1);
    let other = broadcast("B", "third", "", 1);
    assert_eq!(group_channel(&[&first, &same]), "A");
    assert_eq!(group_channel(&[&first, &other]), "");
    assert_eq!(group_channel(&[&other, &first]), "");
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_channel_override_applies_to_the_right_broadcast_and_format() {
    let db = TestDatabase::new().await;
    let insert = Statement::asset(
        "INSERT INTO notification_templates (template_key, channel_id, format_variant, body)
         VALUES ('ALARM_DISPATCH_NOTIFICATION', 'UCtarget', 'plain', $1)",
    );
    db.pool()
        .acquire()
        .await
        .unwrap()
        .execute(&insert, &[&"채널 {{ title }}"])
        .await
        .unwrap();
    let pool = db.open_role_pool(ROLE).await;
    let templates = hololive_dbtest::messages::renderer(&pool).await;
    db.pool()
        .acquire()
        .await
        .unwrap()
        .execute(
            &Statement::asset("DELETE FROM notification_templates WHERE channel_id = 'UCtarget'"),
            &[],
        )
        .await
        .unwrap();
    let renderer = Renderer::new(pool, templates, None);
    let mut members = renderer.members();
    let target = broadcast_event("UCtarget", "abcdefghijk", "제목", 1);
    let other = broadcast_event("UCother", "abcdefghijk", "제목", 1);
    let scoped = renderer
        .render(&[&target], &mut members, false)
        .await
        .unwrap();
    let common = renderer
        .render(&[&other], &mut members, false)
        .await
        .unwrap();
    assert_eq!(scoped.plain, "채널 제목");
    assert_ne!(common.plain, scoped.plain);
    assert_eq!(common.rich_text, scoped.rich_text);
}
