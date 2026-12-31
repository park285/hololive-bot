use std::assert_matches;
use std::sync::Arc;
use std::time::{Duration, SystemTime};

use bytes::Bytes;
use hololive_bot_commands::command::Command;
use hololive_bot_commands::handlers::{ImageOptions, ListEntry, ListReply, ReplySink, TextFile};
use hololive_bot_commands::messaging::Adapter;
use hololive_bot_durability::durability::fixture;
use hololive_bot_durability::durability::{
    ImageType, InboxRepository, OfficialImageRepository, Store, message_identity,
    official_images_path,
};
use hololive_shared::hex::hex;
use hololive_shared::sha256::sha256;
use kakaotalk_bot::Component;
use kakaotalk_bot::event::parse_dispatch;
use kakaotalk_bot::model::{Button, CarouselCards, SimpleImage, SimpleText};
use kakaotalk_bot_runtime::{AdmissionOutcome, EventEnvelope, EventSink, IngressSource};
use tempfile::TempDir;
use time::OffsetDateTime;
use tokio::sync::Notify;
use workercontract::Counters;

use super::{
    Callback, CallbackReply, IMAGE_ALT_TEXT, ImageHost, InboxSink, Item, Message, ReplyBuffer,
    ReplyBuildError, UNSUPPORTED_NOTICE, components, is_message_identity, parse_image_path,
};
use crate::bot::runtime::durable::{Inbound, decode_stored_message};

const ROOM: &str = "kakao:group-1";
const PNG: &[u8] = b"\x89PNG\r\n\x1a\n\0\0\0\rIHDR";

#[tokio::test]
async fn published_images_expire_seven_days_after_their_last_use() {
    let (_dir, store) = open_image_store().await;
    let start = OffsetDateTime::from_unix_timestamp(1_800_000_000).expect("start");
    let week = time::Duration::days(7);
    let at = |offset: time::Duration| {
        OfficialImageRepository::new(store.with_clock(move || start + offset))
    };
    let published = at(time::Duration::ZERO)
        .put(Bytes::from_static(PNG))
        .await
        .expect("put");
    let reused_at = time::Duration::days(3);
    at(reused_at)
        .put(Bytes::from_static(PNG))
        .await
        .expect("reuse");
    assert!(
        at(week + time::Duration::days(1))
            .get(published.digest)
            .await
            .expect("get")
            .is_some()
    );
    assert_eq!(
        at(reused_at + week)
            .get(published.digest)
            .await
            .expect("get expired"),
        None
    );
    store.close().await.expect("close");
}

#[test]
fn all_failed_receipt_keeps_counts_without_assuming_a_callback() {
    let receipt = kakaotalk_bot::wire::decode_send_response(
        http::StatusCode::OK,
        br#"{"totalCount":2,"sendCount":0,"errorCount":2}"#,
    )
    .expect("valid failure receipt");
    let outcome = kakaotalk_bot_runtime::DeliveryOutcome::from_receipt(receipt);
    let super::Delivery::Failed(reason) = super::classify(&outcome) else {
        panic!("expected terminal failure for {receipt:?}");
    };
    assert!(reason.contains("sent=0 total=2"), "{reason}");
    assert!(!reason.contains("callback"), "{reason}");
}

#[test]
fn addressed_text_runs_commands_with_or_without_prefix() {
    let adapter = Adapter::new("!");
    assert_matches!(
        adapter.parse_addressed("라이브").command,
        Command::Live { .. }
    );
    assert_matches!(
        adapter.parse_addressed(" !라이브").command,
        Command::Live { .. }
    );
    assert_eq!(adapter.parse("라이브").command, Command::Unknown);
}

#[test]
fn addressed_mentions_without_a_command_ask_for_help() {
    let adapter = Adapter::new("!");
    assert_eq!(adapter.parse_addressed("").command, Command::Help);
    assert_eq!(adapter.parse_addressed("!").command, Command::Help);
    assert_eq!(
        adapter.parse_addressed("안녕하세요").command,
        Command::Unknown
    );
}

fn texts(components: &[Component]) -> Vec<String> {
    components
        .iter()
        .map(|component| match component {
            Component::SimpleText(text) => text.text.clone(),
            other => panic!("expected simple text, got {other:?}"),
        })
        .collect()
}

fn text_items(texts: &[&str]) -> Vec<Item> {
    texts
        .iter()
        .map(|text| Item::Text((*text).to_owned()))
        .collect()
}

#[test]
fn text_splits_at_line_breaks_within_the_bubble_limit() {
    let line = "가".repeat(600);
    let produced = components(&text_items(&[&format!("{line}\n{line}")]), false);
    assert_eq!(texts(&produced), vec![line.clone(), line]);
}

#[test]
fn text_caps_bubbles_and_marks_the_truncated_tail() {
    let produced = texts(&components(&text_items(&[&"a".repeat(5_000)]), false));
    assert_eq!(produced.len(), 3);
    let last = produced.last().expect("last bubble");
    assert!(last.ends_with("(이하 생략)"));
    assert!(produced.iter().all(|text| text.chars().count() <= 1_000));
}

#[tokio::test]
async fn folded_text_hides_the_body_behind_see_more_at_500_chars() {
    let head = "📅 페코라 방송기록\n총 30개";
    let body: Vec<String> = (0..40)
        .map(|index| format!("방송 {index:02} · 제목 {index}"))
        .collect();
    let folded = format!("{head}{}\n{}", "\u{200b}".repeat(500), body.join("\n"));
    let buffer = ReplyBuffer::new(ROOM, None);
    buffer.send_message(ROOM, &folded).await.expect("text");
    let produced = texts(&buffer.into_components(false));

    let first = &produced[0];
    let cut = first
        .char_indices()
        .nth(500)
        .map_or(first.len(), |(index, _)| index);
    let (visible, shown) = first.split_at(cut);
    assert!(visible.starts_with(head), "{visible}");
    assert_eq!(visible.chars().count(), 500);
    assert_eq!(
        visible.chars().filter(|ch| *ch == '\u{200b}').count(),
        500 - head.chars().count()
    );
    assert!(shown.starts_with("\n방송 00 · 제목 0"), "{shown}");
    assert!(first.chars().count() <= 1_000);
    let rest = produced[1..].join("\n");
    assert!(!rest.contains('\u{200b}'));
    assert_eq!(
        format!("{}\n{rest}", shown.trim_start()).trim_end(),
        body.join("\n")
    );
}

#[test]
fn text_without_a_fold_drops_stray_padding_and_empty_messages() {
    let produced = texts(&components(
        &text_items(&["head\u{200b}tail", "  ", "only\u{200b}\u{200b}\u{200b}"]),
        false,
    ));
    assert_eq!(produced, vec!["headtail".to_owned(), "only".to_owned()]);
}

#[test]
fn group_chat_images_are_simple_images_in_order() {
    let items = vec![
        Item::Text("달력".to_owned()),
        Item::Image("https://img.example/i/a.png".to_owned()),
        Item::Image("https://img.example/i/b.png".to_owned()),
    ];
    let produced = components(&items, false);
    assert_eq!(
        produced,
        vec![
            Component::SimpleText(SimpleText::new("달력")),
            Component::SimpleImage(
                SimpleImage::new("https://img.example/i/a.png").with_alt_text(IMAGE_ALT_TEXT)
            ),
            Component::SimpleImage(
                SimpleImage::new("https://img.example/i/b.png").with_alt_text(IMAGE_ALT_TEXT)
            ),
        ]
    );
    let callback = Callback {
        token: "cb-token-0001".to_owned(),
        received_at_ms: 0,
    };
    CallbackReply::build(produced, callback, false).expect("valid group chat reply");
}

#[test]
fn channel_chat_image_runs_become_one_carousel() {
    let items: Vec<Item> = (0..3)
        .map(|index| Item::Image(format!("https://img.example/i/{index}.png")))
        .collect();
    let produced = components(&items, true);
    let [Component::Carousel(carousel)] = produced.as_slice() else {
        panic!("expected one carousel, got {produced:?}");
    };
    let CarouselCards::BasicCard(cards) = &carousel.cards else {
        panic!("expected basic cards");
    };
    assert_eq!(
        cards
            .iter()
            .map(|card| card.thumbnail.image_url.as_str())
            .collect::<Vec<_>>(),
        vec![
            "https://img.example/i/0.png",
            "https://img.example/i/1.png",
            "https://img.example/i/2.png",
        ]
    );
    let callback = Callback {
        token: "cb-token-0001".to_owned(),
        received_at_ms: 0,
    };
    assert!(CallbackReply::build(produced.clone(), callback.clone(), true).is_ok());
    assert_matches!(
        CallbackReply::build(produced, callback, false),
        Err(ReplyBuildError::Invalid(_)),
    );
}

#[tokio::test]
async fn list_replies_become_list_cards_of_five_with_links_and_thumbnails() {
    let (_dir, store) = open_image_store().await;
    let host = ImageHost::new(
        OfficialImageRepository::new(store),
        "https://short.example/",
    );
    let buffer = ReplyBuffer::new(ROOM, Some(Arc::new(host)));
    assert_eq!(buffer.list_capacity(), 15);
    buffer
        .send_list(ROOM, seven_entry_list(Some("/live")))
        .await
        .expect("list");
    let produced = buffer.into_components(false);
    let [Component::ListCard(first), Component::ListCard(second)] = produced.as_slice() else {
        panic!("expected two list cards, got {produced:?}");
    };
    assert_eq!(first.header.title, "방송 중 · 7개 (1/2)");
    assert_eq!(second.header.title, "방송 중 · 7개 (2/2)");
    assert_eq!((first.items.len(), second.items.len()), (5, 2));
    assert_eq!(first.buttons, Vec::new());
    assert_eq!(
        second.buttons,
        vec![Button::web_link("더보기", "https://short.example/live")]
    );
    let last = &second.items[1];
    assert_eq!(last.title, "멤버6");
    assert_eq!(last.description.as_deref(), Some("방송 6"));
    assert_eq!(
        last.image_url.as_deref(),
        Some("https://i.ytimg.com/vi/v6/mqdefault.jpg")
    );
    assert_eq!(
        last.link.as_ref().and_then(|link| link.web.as_deref()),
        Some("https://youtube.com/watch?v=v6")
    );
    let callback = Callback {
        token: "cb-token-0001".to_owned(),
        received_at_ms: 0,
    };
    CallbackReply::build(produced, callback, false).expect("valid group chat list reply");
}

fn seven_entry_list(more_path: Option<&'static str>) -> ListReply {
    ListReply {
        title: "방송 중 · 7개".to_owned(),
        entries: (0..7)
            .map(|index| ListEntry {
                title: format!("멤버{index}"),
                description: format!("방송 {index}"),
                image_url: format!("https://i.ytimg.com/vi/v{index}/mqdefault.jpg"),
                link: format!("https://youtube.com/watch?v=v{index}"),
            })
            .collect(),
        more_path: more_path.map(str::to_owned),
    }
}

#[tokio::test]
async fn list_more_button_needs_a_public_origin() {
    let buffer = ReplyBuffer::new(ROOM, None);
    buffer
        .send_list(ROOM, seven_entry_list(Some("/live")))
        .await
        .expect("list");
    let produced = buffer.into_components(false);
    assert!(
        produced.iter().all(|component| matches!(
            component,
            Component::ListCard(card) if card.buttons.is_empty()
        )),
        "{produced:?}"
    );
}

#[tokio::test]
async fn reply_buffer_without_image_hosting_rejects_images() {
    let buffer = ReplyBuffer::new(ROOM, None);
    assert!(!buffer.supports_images());
    buffer.send_message(ROOM, "**안녕**").await.expect("text");
    buffer
        .send_text_file(
            ROOM,
            TextFile {
                name: "schedule.txt",
                text: "일정",
            },
        )
        .await
        .expect("text file");
    assert!(
        buffer
            .send_images(ROOM, &[Bytes::from_static(PNG)], ImageOptions::default())
            .await
            .is_err()
    );
    assert!(buffer.send_message("kakao:other", "x").await.is_err());
    assert!(buffer.images_rejected());
    buffer.push_notice();
    assert_eq!(
        texts(&buffer.into_components(false)),
        vec![
            "안녕".to_owned(),
            "일정".to_owned(),
            UNSUPPORTED_NOTICE.to_owned()
        ]
    );
}

#[tokio::test]
async fn reply_buffer_publishes_images_at_content_addressed_urls() {
    let (_dir, store) = open_image_store().await;
    let images = OfficialImageRepository::new(store.clone());
    let host = Arc::new(ImageHost::new(images.clone(), "https://img.example/"));
    let buffer = ReplyBuffer::new(ROOM, Some(host));
    assert!(buffer.supports_images());
    let png = Bytes::from_static(PNG);
    buffer
        .send_images(ROOM, &[png.clone(), png.clone()], ImageOptions::default())
        .await
        .expect("publish");
    assert!(
        buffer
            .send_images(
                ROOM,
                &[Bytes::from_static(b"not an image")],
                ImageOptions::default()
            )
            .await
            .is_err()
    );
    assert!(!buffer.images_rejected());

    let produced = buffer.into_components(false);
    let urls: Vec<&str> = produced
        .iter()
        .map(|component| match component {
            Component::SimpleImage(image) => image.image_url.as_str(),
            other => panic!("expected image, got {other:?}"),
        })
        .collect();
    let expected = format!("https://img.example/i/{}.png", hex(&sha256(PNG)));
    assert_eq!(urls, vec![expected.as_str(), expected.as_str()]);

    let path = expected.strip_prefix("https://img.example").expect("path");
    let (digest, kind) = parse_image_path(path).expect("parse");
    assert_eq!(kind, ImageType::Png);
    let stored = images.get(digest).await.expect("get").expect("stored");
    assert_eq!(stored.bytes, png);
    assert_eq!(parse_image_path(&path.replace(".png", ".PNG")), None);
    assert_eq!(parse_image_path(&path.to_uppercase()), None);
    store.close().await.expect("close");
}

#[test]
fn stored_official_messages_decode_by_identity_namespace() {
    let message = Message {
        id: 42,
        content: "라이브".to_owned(),
        group_key: "group-1".to_owned(),
        user_key: "user-1".to_owned(),
        channel_chatroom: true,
        callback: None,
    };
    let identity = message.identity();
    assert_eq!(identity, "message:kakao:42");
    assert!(is_message_identity(&identity));
    assert!(!is_message_identity(&message_identity("42")));
    let payload = serde_json::to_string(&message).expect("encode");
    match decode_stored_message(&identity, &payload).expect("decode") {
        Inbound::Official(decoded) => assert_eq!(decoded, message),
        Inbound::Iris(_) => panic!("official identity decoded as iris"),
    }
}

#[tokio::test]
async fn official_image_store_has_a_separate_ledger_from_reply_media() {
    let dir = tempfile::tempdir().expect("tempdir");
    let durable_path = dir.path().join("durable").join("bot.sqlite");
    let durable = Store::open(durable_path.clone())
        .await
        .expect("open durable");
    let images = Store::open_official_images(official_images_path(&durable_path))
        .await
        .expect("open images");
    OfficialImageRepository::new(images.clone())
        .put(Bytes::from_static(PNG))
        .await
        .expect("put");
    let replies = migration_names(&durable).await;
    let official = migration_names(&images).await;
    assert!(
        replies
            .split(',')
            .any(|name| name == "0002_reply_media.sql")
    );
    assert!(
        official
            .split(',')
            .any(|name| name == "0001_kakao_official_images.sql")
    );
    assert!(
        replies
            .split(',')
            .all(|name| !official.split(',').any(|other| name == other))
    );
    images.close().await.expect("close images");
    durable.close().await.expect("close durable");
}

async fn migration_names(store: &Store) -> String {
    fixture::read(store, |connection| {
        connection.query_row(
            "SELECT group_concat(name, ',' ORDER BY version) FROM sqlitedb_migrations",
            [],
            |row| row.get::<_, String>(0),
        )
    })
    .await
    .expect("ledger")
}

async fn open_image_store() -> (TempDir, Store) {
    let dir = tempfile::tempdir().expect("tempdir");
    let durable = dir.path().join("durable").join("bot.sqlite");
    let store = Store::open_official_images(official_images_path(&durable))
        .await
        .expect("open image store");
    (dir, store)
}

async fn open_store() -> (TempDir, Store) {
    let dir = tempfile::tempdir().expect("tempdir");
    let store = Store::open(dir.path().join("durable").join("bot.sqlite"))
        .await
        .expect("open store");
    (dir, store)
}

fn message_envelope(received_at: SystemTime) -> EventEnvelope {
    let frame = r#"{"op":0,"s":1,"t":"MESSAGE_CREATE","d":{"id":7,"content":"!라이브","timestamp":"2026-12-10T07:09:45Z","isChannelChatroom":false,"botGroupKey":"group-1","botUserKey":"user-1","callbackToken":"cb-token-0001"}}"#;
    let dispatch = parse_dispatch(frame.as_bytes(), received_at).expect("dispatch");
    EventEnvelope::new(dispatch, IngressSource::Gateway, received_at)
}

#[tokio::test]
async fn gateway_messages_are_admitted_once_with_their_callback_token() {
    let (_dir, store) = open_store().await;
    let inbox = InboxRepository::new(store.clone());
    let wake = Arc::new(Notify::new());
    let sink = InboxSink::new(
        inbox.clone(),
        Arc::clone(&wake),
        Arc::new(Counters::default()),
    );
    let received_at = SystemTime::UNIX_EPOCH + Duration::from_hours(500_000);

    assert_eq!(
        sink.admit(message_envelope(received_at)).await,
        Ok(AdmissionOutcome::Accepted)
    );
    assert_eq!(
        sink.admit(message_envelope(received_at)).await,
        Ok(AdmissionOutcome::AlreadyAccepted)
    );

    let claim = inbox
        .claim("claim-token-1", Duration::from_secs(5))
        .await
        .expect("claim")
        .expect("admitted message");
    assert_eq!(claim.room_id, ROOM);
    let Inbound::Official(message) =
        decode_stored_message(&claim.message_id, &claim.payload).expect("decode")
    else {
        panic!("official message decoded as iris");
    };
    assert_eq!(message.content, "!라이브");
    let callback = message.callback.expect("callback token");
    let token = callback.restore().expect("restore token");
    assert_eq!(token.expose(), "cb-token-0001");
    assert_eq!(token.received_at(), received_at);
    store.close().await.expect("close");
}
