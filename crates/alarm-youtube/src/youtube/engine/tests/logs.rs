use std::collections::BTreeMap;
use std::fmt;
use std::sync::{Arc, Mutex, PoisonError};

use hololive_db::postgres::Statement;
use hololive_model::contracts::youtube::OutboxKind;
use hololive_shared::privacylog::identifier_token;
use tracing::field::{Field, Visit};
use tracing::span::{Attributes, Id, Record};
use tracing::subscriber::DefaultGuard;
use tracing::{Dispatch, Event, Metadata, Subscriber};

use super::iris::Reply;
use super::{CHANNEL, Fixture, video};

const KIND: OutboxKind = OutboxKind::NewShort;
const ROOM: &str = "room-a";
const RATE_LIMITED: Reply = Reply::Json(429, r#"{"message":"slow down"}"#);
const REJECTED: Reply = Reply::Json(400, r#"{"message":"bad request"}"#);
const UNAVAILABLE: Reply = Reply::Json(503, r#"{"message":"unavailable"}"#);
const SENT_ROWS: Statement = Statement::asset(
    "SELECT member_ids FROM youtube_notification_send_request WHERE cardinality(member_ids) = 2",
);
const BASE_ID: Statement = Statement::asset(
    "SELECT base_id FROM youtube_notification_send_request WHERE cardinality(member_ids) = 2",
);
const OTHER_ROWS: Statement = Statement::asset(
    "SELECT COALESCE(array_agg(id ORDER BY id), '{}') FROM youtube_notification_delivery
     WHERE id <> ALL($1::bigint[])",
);
const REJECT_GROUPED_REQUEST: Statement = Statement::asset(
    "ALTER TABLE youtube_notification_send_request ADD CONSTRAINT reject_grouped
     CHECK (cardinality(member_ids) <> 2)",
);
const REJECT_SINGLE_REQUEST: Statement = Statement::asset(
    "ALTER TABLE youtube_notification_send_request ADD CONSTRAINT reject_single
     CHECK (cardinality(member_ids) <> 1)",
);
const REJECT_SENT: Statement = Statement::asset(
    "ALTER TABLE youtube_notification_delivery ADD CONSTRAINT reject_sent CHECK (status <> 'SENT')",
);

type Fields = BTreeMap<String, String>;

#[derive(Clone, Default)]
struct Capture(Arc<Mutex<Vec<Fields>>>);

struct Collect<'a>(&'a mut Fields);

impl Visit for Collect<'_> {
    fn record_str(&mut self, field: &Field, value: &str) {
        self.0.insert(field.name().to_owned(), value.to_owned());
    }

    fn record_debug(&mut self, field: &Field, value: &dyn fmt::Debug) {
        self.0.insert(field.name().to_owned(), format!("{value:?}"));
    }
}

impl Subscriber for Capture {
    fn enabled(&self, _: &Metadata<'_>) -> bool {
        true
    }

    fn new_span(&self, _: &Attributes<'_>) -> Id {
        Id::from_u64(1)
    }

    fn record(&self, _: &Id, _: &Record<'_>) {}

    fn record_follows_from(&self, _: &Id, _: &Id) {}

    fn event(&self, event: &Event<'_>) {
        let mut fields = Fields::new();
        event.record(&mut Collect(&mut fields));
        self.0
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .push(fields);
    }

    fn enter(&self, _: &Id) {}

    fn exit(&self, _: &Id) {}
}

struct Logs {
    capture: Capture,
    _default: DefaultGuard,
    _second_dispatch: Dispatch,
}

impl Logs {
    fn start() -> Self {
        let second_dispatch = Dispatch::new(Capture::default());
        let capture = Capture::default();
        Self {
            _default: tracing::subscriber::set_default(capture.clone()),
            capture,
            _second_dispatch: second_dispatch,
        }
    }

    fn matching(&self, text: &str) -> Vec<Fields> {
        self.capture
            .0
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .iter()
            .filter(|fields| fields["message"].contains(text))
            .cloned()
            .collect()
    }
}

fn fields(pairs: &[(&str, &str)]) -> Fields {
    pairs
        .iter()
        .map(|(name, value)| ((*name).to_owned(), (*value).to_owned()))
        .collect()
}

fn without_error(mut event: Fields) -> Fields {
    event.remove("error").expect("the failure cause");
    event
}

async fn two_shorts(fx: &Fixture) {
    fx.subscribe(ROOM, KIND).await;
    fx.video(KIND, "shrtlog0001", "one").await;
    fx.video(KIND, "shrtlog0002", "two").await;
}

async fn two_shorts_and_an_alias(fx: &Fixture) {
    two_shorts(fx).await;
    fx.outbox(KIND, "shrtlog0001", &video(KIND, "shrtlog0001", "one"))
        .await;
}

async fn started_rows(fx: &Fixture) -> Fields {
    let sent: Vec<i64> = fx.scalar(&SENT_ROWS, &[]).await;
    let aliases: Vec<i64> = fx.scalar(&OTHER_ROWS, &[&sent]).await;
    assert_eq!((sent.len(), aliases.len()), (2, 1));
    let base_id: String = fx.scalar(&BASE_ID, &[]).await;
    fields(&[
        ("delivery_ids", &format!("{sent:?}")),
        ("follower_delivery_ids", &format!("{aliases:?}")),
        ("request_base_id", &base_id),
        ("generation", "0"),
        ("room_id", &identifier_token(ROOM)),
    ])
}

fn grouped(rows: &Fields, message: &str) -> Fields {
    let mut event = rows.clone();
    event.extend(fields(&[
        ("channel_id", CHANNEL),
        ("kind", KIND.into_str()),
        ("count", "2"),
        ("message", message),
    ]));
    event
}

#[tokio::test]
async fn an_accepted_grouped_send_logs_its_rows_aliases_and_request() {
    let fx = Fixture::new().await;
    two_shorts_and_an_alias(&fx).await;
    let logs = Logs::start();

    fx.process().await;

    let rows = started_rows(&fx).await;
    assert_eq!(
        logs.matching("rouped"),
        [grouped(&rows, "Sent grouped delivery")]
    );
}

#[tokio::test]
async fn a_reissued_group_logs_the_generation_used_by_each_attempt() {
    let fx = Fixture::new().await;
    fx.subscribe(ROOM, KIND).await;
    let first = fx.video(KIND, "shrtlog0001", "one").await;
    let second = fx.video(KIND, "shrtlog0002", "two").await;
    fx.iris.script([Reply::Json(
        409,
        r#"{"message":"x","code":"CLIENT_REQUEST_ID_FAILED"}"#,
    )]);
    let logs = Logs::start();

    fx.process().await;
    fx.retry_now(first).await;
    fx.retry_now(second).await;
    fx.process().await;

    let attempts = logs.matching("rouped delivery");
    let [failed, sent] = &attempts[..] else {
        panic!("expected a reissue and a success: {attempts:?}");
    };
    assert_eq!(failed["message"], "Failed to send grouped delivery");
    assert_eq!(sent["message"], "Sent grouped delivery");
    assert_eq!(failed["generation"], "0");
    assert_eq!(sent["generation"], "1");
    assert_eq!(failed["request_base_id"], sent["request_base_id"]);
    assert_eq!(failed["delivery_ids"], sent["delivery_ids"]);
    assert_eq!(sent["follower_delivery_ids"], "[]");
}

#[tokio::test]
async fn a_grouped_send_that_was_not_accepted_logs_its_rows_aliases_and_request() {
    for (reply, message) in [
        (RATE_LIMITED, "Failed to send grouped delivery"),
        (
            UNAVAILABLE,
            "Grouped delivery send outcome unknown, holding rows for stale sending quarantine",
        ),
        (
            REJECTED,
            "Grouped delivery send failed, falling back to version-fenced individual deliveries",
        ),
    ] {
        let fx = Fixture::new().await;
        two_shorts_and_an_alias(&fx).await;
        fx.iris.script([reply]);
        let logs = Logs::start();

        fx.process().await;

        let mut expected = grouped(&started_rows(&fx).await, message);
        expected.insert("dedupe_key.count".to_owned(), "2".to_owned());
        let events: Vec<Fields> = logs
            .matching("rouped")
            .into_iter()
            .map(without_error)
            .collect();
        assert_eq!(events, [expected]);
    }
}

#[tokio::test]
async fn an_unfrozen_grouped_fallback_logs_the_rows_left_in_sending() {
    let fx = Fixture::new().await;
    two_shorts_and_an_alias(&fx).await;
    fx.run(&REJECT_SINGLE_REQUEST, &[]).await;
    fx.iris.script([REJECTED]);
    let logs = Logs::start();

    fx.process().await;

    let message = "Failed to freeze grouped fallback";
    let mut expected = started_rows(&fx).await;
    expected.insert("message".to_owned(), message.to_owned());
    let events: Vec<Fields> = logs
        .matching(message)
        .into_iter()
        .map(without_error)
        .collect();
    assert_eq!(events, [expected]);
}

#[tokio::test]
async fn an_unconfirmed_transition_logs_the_same_rows_as_the_grouped_logs() {
    let fx = Fixture::new().await;
    two_shorts_and_an_alias(&fx).await;
    fx.run(&REJECT_SENT, &[]).await;
    let logs = Logs::start();

    fx.process().await;

    let message = "YouTube delivery lifecycle transition was not confirmed";
    let mut expected = started_rows(&fx).await;
    expected.extend(fields(&[
        ("operation", "complete_sent"),
        ("outcome", "conflict"),
        ("delivery_count", "2"),
        ("send_state", "accepted"),
        ("message", message),
    ]));
    let events: Vec<Fields> = logs
        .matching(message)
        .into_iter()
        .map(without_error)
        .collect();
    assert_eq!(events, [expected]);
}

#[tokio::test]
async fn a_request_that_was_never_frozen_logs_only_the_claimed_rows() {
    let fx = Fixture::new().await;
    two_shorts(&fx).await;
    fx.run(&REJECT_GROUPED_REQUEST, &[]).await;
    let logs = Logs::start();

    fx.process().await;

    let message = "Failed to freeze delivery request; preserving preparation";
    let claimed: Vec<i64> = fx.scalar(&OTHER_ROWS, &[&Vec::<i64>::new()]).await;
    assert_eq!(claimed.len(), 2);
    let events: Vec<Fields> = logs
        .matching(message)
        .into_iter()
        .map(without_error)
        .collect();
    assert_eq!(
        events,
        [fields(&[
            ("delivery_ids", &format!("{claimed:?}")),
            ("room_id", &identifier_token(ROOM)),
            ("message", message),
        ])]
    );
}
