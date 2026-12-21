use std::collections::VecDeque;
use std::future::Future;
use std::sync::{Arc, Mutex, PoisonError};

use bytes::Bytes;
use hololive_bot_commands::formatter::Formatter;
use hololive_bot_commands::handlers::{
    ImageOptions, ReplySink, ScopedReplySink, SendError, TextFile, send_error,
};
use hololive_bot_commands::messaging::ErrorKey;
use hololive_dbtest::TestDatabase;
use hololive_store::messagestrings::MessageStrings;
use hololive_store::template::Format;
use iris_client::{
    AUTH_EPOCH_MISMATCH_CODE, Error as IrisError, FileOptions, HttpError,
    ImageOptions as IrisImageOptions, MediaContentType, REPLY_REISSUE_MAX_GENERATIONS,
    ReissueError, ReplyAcceptedResponse, ReplyFile, ReplyMeta, TextOptions, TransportError,
};

use super::support::{FakeRoomDir, MemoryOutbox};
use crate::bot::official::PushReply;
use crate::bot::orchestration::transport::{
    MAX_TEXT_FILE_BYTES, NoticeReplySink, OutboxTransport, ReplyClient, RequestReplySink,
    RoomChatHint, StoredReply, StoredReplyKind, dispatch_stored_reply,
    reissued_reply_client_request_id, reply_client_request_id,
};

type ResponseQueue = Mutex<VecDeque<Result<ReplyAcceptedResponse, IrisError>>>;

#[derive(Clone)]
struct RecordedCall {
    kind: &'static str,
    room: String,
    client_request_id: String,
    thread_id: String,
    content_type: String,
}

#[derive(Default)]
struct FakeReplyClient {
    responses: ResponseQueue,
    calls: Mutex<Vec<RecordedCall>>,
}

#[derive(Clone, Copy)]
struct CallSpec<'a> {
    kind: &'static str,
    room: &'a str,
    meta: &'a ReplyMeta,
    content_type: &'a str,
}

impl FakeReplyClient {
    fn with_responses(items: Vec<Result<ReplyAcceptedResponse, IrisError>>) -> Self {
        Self {
            responses: Mutex::new(items.into()),
            calls: Mutex::new(Vec::new()),
        }
    }

    fn next(&self, spec: CallSpec<'_>) -> Result<ReplyAcceptedResponse, IrisError> {
        self.calls
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .push(RecordedCall {
                kind: spec.kind,
                room: spec.room.to_owned(),
                client_request_id: spec
                    .meta
                    .client_request_id
                    .as_deref()
                    .unwrap_or_default()
                    .to_owned(),
                thread_id: spec
                    .meta
                    .thread_id
                    .as_deref()
                    .unwrap_or_default()
                    .to_owned(),
                content_type: spec.content_type.to_owned(),
            });
        self.responses
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .pop_front()
            .expect("queued fake response")
    }
}

impl ReplyClient for FakeReplyClient {
    fn send_message(
        &self,
        room: &str,
        _msg: &str,
        opt: &TextOptions,
    ) -> impl Future<Output = Result<ReplyAcceptedResponse, IrisError>> + Send {
        std::future::ready(self.next(CallSpec {
            kind: "text",
            room,
            meta: &opt.meta,
            content_type: "",
        }))
    }

    fn send_rich_text(
        &self,
        room: &str,
        _md: &str,
        opt: &TextOptions,
    ) -> impl Future<Output = Result<ReplyAcceptedResponse, IrisError>> + Send {
        std::future::ready(self.next(CallSpec {
            kind: "richtext",
            room,
            meta: &opt.meta,
            content_type: "",
        }))
    }

    fn send_image(
        &self,
        room: &str,
        _img: Bytes,
        opt: &IrisImageOptions,
    ) -> impl Future<Output = Result<ReplyAcceptedResponse, IrisError>> + Send {
        let mime = opt
            .content_type
            .as_ref()
            .map_or("", MediaContentType::as_str);
        std::future::ready(self.next(CallSpec {
            kind: "image",
            room,
            meta: &opt.meta,
            content_type: mime,
        }))
    }

    fn send_multiple_images(
        &self,
        room: &str,
        _imgs: &[Bytes],
        meta: &ReplyMeta,
    ) -> impl Future<Output = Result<ReplyAcceptedResponse, IrisError>> + Send {
        std::future::ready(self.next(CallSpec {
            kind: "images",
            room,
            meta,
            content_type: "",
        }))
    }

    fn send_file(
        &self,
        room: &str,
        _file: &ReplyFile,
        opt: &FileOptions,
    ) -> impl Future<Output = Result<ReplyAcceptedResponse, IrisError>> + Send {
        std::future::ready(self.next(CallSpec {
            kind: "text_file",
            room,
            meta: &opt.meta,
            content_type: "",
        }))
    }
}

#[tokio::test]
async fn an_album_keeps_its_bytes_outside_json_in_the_original_order() {
    let outbox = Arc::new(MemoryOutbox::default());
    let transport = OutboxTransport::new(Arc::clone(&outbox), None::<FakeRoomDir>, false);
    let sink = RequestReplySink::new(&transport, "message:album", Some("thread-9"), Format::Plain);
    let images = [
        Bytes::from_static(&[0xff, 0, 3]),
        Bytes::from_static(&[4, 5]),
    ];
    sink.send_images("room-a", &images, ImageOptions::default())
        .await
        .expect("stage album");
    let entries = outbox
        .entries
        .lock()
        .unwrap_or_else(PoisonError::into_inner);
    assert_eq!(entries[0].images, images);
    assert_eq!(
        serde_json::from_str::<serde_json::Value>(&entries[0].payload).unwrap(),
        serde_json::json!({"kind":"images", "thread_id":"thread-9"})
    );
}

#[tokio::test]
async fn empty_originals_never_reach_the_outbox() {
    let outbox = Arc::new(MemoryOutbox::default());
    let transport = OutboxTransport::new(Arc::clone(&outbox), None::<FakeRoomDir>, false);
    let sink = RequestReplySink::new(&transport, "message:album", None, Format::Plain);
    let images = [Bytes::from_static(b"valid"), Bytes::new()];
    for batch in [&images[..0], &images[1..], &images[..]] {
        assert!(matches!(
            sink.send_images("room-a", batch, ImageOptions::default())
                .await,
            Err(SendError::Failed(_))
        ));
    }
    assert!(
        outbox
            .entries
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .is_empty()
    );
}

#[test]
fn reply_client_request_id_derives_and_reissues_deterministically() {
    let direct = reply_client_request_id("abc-123", 2);
    assert_eq!(direct, "hololive:v1:abc-123:reply:2");

    let hashed = reply_client_request_id("msg/with invalid chars?", 0);
    assert!(hashed.starts_with("hololive:v1:h"), "{hashed}");
    assert!(hashed.ends_with(":reply:0"), "{hashed}");

    assert_eq!(
        reissued_reply_client_request_id(&direct, 1).expect("reissue"),
        "hololive:v1:abc-123:reply:2:r1"
    );
    let fallback = reissued_reply_client_request_id("msg with spaces!", 2).expect("hashed reissue");
    assert!(fallback.ends_with(":reply:0:r2"), "{fallback}");
    assert!(matches!(
        reissued_reply_client_request_id(&direct, REPLY_REISSUE_MAX_GENERATIONS + 1),
        Err(ReissueError::GenerationOutOfRange { .. })
    ));
}

#[tokio::test]
async fn dispatch_stored_reply_reissues_on_pre_handoff_conflict_and_flags_unknown_outcomes() {
    let conflict = IrisError::http(
        HttpError::new(
            409,
            "http://iris/reply",
            r#"{"code":"CLIENT_REQUEST_ID_FAILED","message":"failed"}"#,
        )
        .with_code(Some("CLIENT_REQUEST_ID_FAILED".to_owned())),
    );
    let accepted: ReplyAcceptedResponse = serde_json::from_value(serde_json::json!({
        "success": true,
        "delivery": "queued",
        "requestId": "iris-req-42",
    }))
    .expect("reply accepted");
    let client = FakeReplyClient::with_responses(vec![Err(conflict), Ok(accepted)]);
    let payload = br#"{"kind":"image","thread_id":"th-1","image_content_type":"image/png"}"#;
    let images = [Bytes::from_static(&[0x89, b'P', b'N', b'G'])];
    let accepted = dispatch_stored_reply(
        &client,
        "room-1",
        (payload, &images),
        "hololive:v1:m1:reply:0",
    )
    .await
    .expect("reissued accepted");
    assert_eq!(accepted, "iris-req-42");
    {
        let calls = client.calls.lock().unwrap_or_else(PoisonError::into_inner);
        assert_eq!(calls.len(), 2);
        assert_eq!(calls[0].client_request_id, "hololive:v1:m1:reply:0");
        assert_eq!(calls[1].client_request_id, "hololive:v1:m1:reply:0:r1");
        assert_eq!(calls[1].kind, "image");
        assert_eq!(calls[1].room, "room-1");
        assert_eq!(calls[1].content_type, "image/png");
        assert_eq!(calls[1].thread_id, "th-1");
    }

    let no_id_client = FakeReplyClient::with_responses(vec![Ok(ReplyAcceptedResponse::default())]);
    let err = dispatch_stored_reply(
        &no_id_client,
        "room-1",
        (payload, &images),
        "hololive:v1:m2:reply:0",
    )
    .await
    .expect_err("empty request id must be outcome unknown");
    assert!(err.is_outcome_unknown(), "{err:?}");
}

fn assert_sink_ordinals_and_kinds(outbox: &MemoryOutbox) {
    let entries = outbox
        .entries
        .lock()
        .unwrap_or_else(PoisonError::into_inner);
    assert_eq!(entries.len(), 4);
    assert_eq!((entries[0].ordinal, entries[1].ordinal), (0, 1));
    assert_eq!(entries[1].images, [Bytes::from_static(b"a")]);
    assert!(
        entries[0].payload.contains("\"kind\":\"text\""),
        "{}",
        entries[0].payload
    );
    assert_eq!((entries[2].ordinal, entries[3].ordinal), (0, 1));
    assert!(
        entries[2].payload.contains("\"kind\":\"richtext\""),
        "{}",
        entries[2].payload
    );
}

#[tokio::test]
async fn request_and_notice_sinks_track_ordinals_and_markdown_mode() {
    let outbox = Arc::new(MemoryOutbox::default());
    let rooms = FakeRoomDir {
        open_rooms: vec!["open-room".to_owned()],
        ..FakeRoomDir::default()
    };
    let transport = Arc::new(OutboxTransport::new(Arc::clone(&outbox), Some(rooms), true));
    let hint = RoomChatHint {
        room_type: "OM",
        room_link_id: "123",
    };
    assert_eq!(
        transport.reply_format("open-room", Some(hint)).await,
        Format::RichText
    );

    let sink = RequestReplySink::new(&transport, "message:m1", Some("th-2"), Format::Plain);
    sink.send_message("room-a", "**hello**")
        .await
        .expect("plain msg");
    sink.send_images(
        "room-a",
        &[Bytes::from_static(b"a")],
        ImageOptions::default(),
    )
    .await
    .expect("image");

    let holder = NoticeReplySink::new(Arc::clone(&transport));
    let notice = holder.delivery_scope();
    assert!(notice.send_message("open-room", "no id").await.is_err());
    notice
        .send_message_with_identity("open-room", "headline", Some("schedule-notice:1:open-room"))
        .await
        .expect("notice 0");
    notice
        .send_text_file_with_options(
            "open-room",
            TextFile {
                name: "s.txt",
                text: "body",
                reply_identity: Some("schedule-notice:1:open-room"),
            },
        )
        .await
        .expect("notice 1");

    assert_sink_ordinals_and_kinds(&outbox);
}

#[tokio::test]
async fn a_notice_scope_keeps_every_identity_ordinal() {
    let outbox = Arc::new(MemoryOutbox::default());
    let transport = Arc::new(OutboxTransport::new(
        Arc::clone(&outbox),
        Some(FakeRoomDir::default()),
        true,
    ));
    let holder = NoticeReplySink::new(Arc::clone(&transport));
    let notice = holder.delivery_scope();
    for index in 0..=512 {
        let identity = format!("notice:{index}");
        notice
            .send_message_with_identity("room-a", "headline", Some(&identity))
            .await
            .expect("notice");
    }
    notice
        .send_message_with_identity("room-a", "again", Some("notice:0"))
        .await
        .expect("repeat");
    let entries = outbox
        .entries
        .lock()
        .unwrap_or_else(PoisonError::into_inner);
    assert_eq!(entries.last().map(|entry| entry.ordinal), Some(1));
}

fn staged_pushes(outbox: &MemoryOutbox) -> Vec<(String, u64, String)> {
    let entries = outbox
        .entries
        .lock()
        .unwrap_or_else(PoisonError::into_inner);
    entries
        .iter()
        .map(|entry| {
            let push: PushReply = serde_json::from_str(&entry.payload).expect("push payload");
            let value = serde_json::to_value(&push.response).expect("response json");
            let text = value["template"]["outputs"][0]["simpleText"]["text"]
                .as_str()
                .expect("text")
                .to_owned();
            (entry.room_id.clone(), entry.ordinal, text)
        })
        .collect()
}

#[tokio::test]
async fn notices_to_official_rooms_stage_push_replies_in_order() {
    let outbox = Arc::new(MemoryOutbox::default());
    let transport = Arc::new(OutboxTransport::new(
        Arc::clone(&outbox),
        Some(FakeRoomDir::default()),
        true,
    ));
    let holder = NoticeReplySink::new(Arc::clone(&transport));
    let notice = holder.delivery_scope();
    let room = "kakao:group-1";
    let identity = Some("schedule-notice:1:kakao:group-1");
    notice
        .send_message_with_identity(room, "**페코라** 새 일정", identity)
        .await
        .expect("headline");
    notice
        .send_text_file_with_options(
            room,
            TextFile {
                name: "schedule.txt",
                text: "월 21:00 방송",
                reply_identity: identity,
            },
        )
        .await
        .expect("schedule text");
    let image = ImageOptions {
        content_type: None,
        reply_identity: identity,
    };
    let unhosted = notice
        .send_images(room, &[Bytes::from_static(b"png")], image)
        .await;
    assert!(unhosted.is_err());

    assert_eq!(
        staged_pushes(&outbox),
        [
            (room.to_owned(), 0, "페코라 새 일정".to_owned()),
            (room.to_owned(), 1, "월 21:00 방송".to_owned())
        ]
    );
}

#[tokio::test]
async fn text_file_bounds_and_outbox_failures_produce_expected_errors() {
    let outbox = Arc::new(MemoryOutbox::default());
    let transport = OutboxTransport::new(Arc::clone(&outbox), None::<FakeRoomDir>, false);
    let sink = RequestReplySink::new(&transport, "message:m1", None, Format::Plain);
    assert!(sink.send_text_file("r", "a.txt", "").await.is_err());
    let oversized = "x".repeat(MAX_TEXT_FILE_BYTES + 1);
    assert!(sink.send_text_file("r", "a.txt", &oversized).await.is_err());

    *outbox
        .fail_next
        .lock()
        .unwrap_or_else(PoisonError::into_inner) = Some("disk io".to_owned());
    let err = sink
        .send_message("r", "hi")
        .await
        .expect_err("outbox error -> outcome unknown");
    assert!(matches!(err, SendError::OutcomeUnknown(_)), "{err:?}");
}

#[tokio::test]
async fn dispatch_stored_reply_does_not_classify_not_sent_transport_as_unknown() {
    let payload = serde_json::to_vec(&StoredReply {
        file_name: String::new(),
        kind: StoredReplyKind::Text,
        message: "hello".to_owned(),
        thread_id: String::new(),
        image_content_type: String::new(),
    })
    .expect("json");
    let not_sent_cause = IrisError::http(
        HttpError::new(401, "http://iris/reply", "")
            .with_code(Some(AUTH_EPOCH_MISMATCH_CODE.to_owned())),
    );
    let not_sent = IrisError::transport(TransportError::new(
        "post",
        "http://iris/reply",
        false,
        Some(not_sent_cause),
    ));
    assert!(not_sent.is_not_sent());

    let client = FakeReplyClient::with_responses(vec![Err(not_sent)]);
    let err = dispatch_stored_reply(&client, "room-1", (&payload, &[]), "hololive:v1:m3:reply:0")
        .await
        .expect_err("not_sent transport must fail");
    assert!(!err.is_outcome_unknown(), "{err:?}");

    let sent_transport = IrisError::transport(TransportError::new(
        "post",
        "http://iris/reply",
        false,
        None,
    ));
    let client_unknown = FakeReplyClient::with_responses(vec![Err(sent_transport)]);
    let unknown_err = dispatch_stored_reply(
        &client_unknown,
        "room-1",
        (&payload, &[]),
        "hololive:v1:m4:reply:0",
    )
    .await
    .expect_err("transport without not_sent must be unknown");
    assert!(unknown_err.is_outcome_unknown(), "{unknown_err:?}");
}

#[tokio::test]
async fn send_error_rejects_empty_error_text_without_recording_outbox() {
    let db = TestDatabase::new().await;
    let pool = db.open_role_pool("hololive_runtime").await;
    let formatter = Formatter::new(
        "!",
        hololive_dbtest::messages::renderer(&pool).await,
        MessageStrings::default(),
        true,
    );
    let outbox = Arc::new(MemoryOutbox::default());
    let transport = OutboxTransport::new(Arc::clone(&outbox), None::<FakeRoomDir>, false);
    let sink = RequestReplySink::new(&transport, "message:m1", None, Format::Plain);

    let err = send_error(
        &sink,
        &formatter,
        "room-1",
        ErrorKey::AlarmNeedMemberNameAdd,
    )
    .await
    .expect_err("empty error text must be rejected");
    assert!(matches!(err, SendError::Failed(_)), "{err:?}");
    assert!(
        outbox
            .entries
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .is_empty()
    );
}
