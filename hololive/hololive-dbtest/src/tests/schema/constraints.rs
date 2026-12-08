use hololive_shared::postgres::{Error, Querier, SqlState, Statement};

use super::{lease, rejected, texts};
use crate::TestDatabase;

const INSERT_ACL_ROOM: Statement =
    Statement::asset("INSERT INTO acl_rooms(room_id, list_type) VALUES ($1, 'whitelist')");
const INSERT_SEND_UNIT: Statement = Statement::asset(
    "INSERT INTO alarm_dispatch_send_units (unit_key, dispatch_group_key, room_id, client_request_id)
     VALUES (encode(sha256(convert_to($1, 'UTF8')), 'hex'), $1, 'room-1', $1) RETURNING id",
);
const SEND_UNIT_SHAPE: Statement = Statement::asset(
    "SELECT array_agg(conname || ':' || convalidated::text ORDER BY conname) FROM pg_constraint
     WHERE conrelid = 'public.alarm_dispatch_send_units'::regclass
       AND conname LIKE 'chk_alarm_send_unit_handoff_shape%'",
);
const INSERT_SEND_REQUEST: Statement = Statement::asset(
    "INSERT INTO youtube_notification_send_request
        (base_id, room_id, message, message_hash, route, dedupe_keys, member_ids)
     VALUES ($1, 'room-1', 'body', repeat('a', 64), 'text', ARRAY[$1], ARRAY[1]::BIGINT[])",
);
const SEND_REQUEST_SHAPE: Statement = Statement::asset(
    "SELECT array_agg(conname || ':' || convalidated::text ORDER BY conname) FROM pg_constraint
     WHERE conrelid = 'public.youtube_notification_send_request'::regclass
       AND conname LIKE 'chk_youtube_send_request_handoff_shape%'",
);
const INSERT_EVENT: Statement = Statement::asset(
    "INSERT INTO alarm_dispatch_events (event_key, payload_hash, alarm_type, channel_id, stream_id, category, payload)
     VALUES ($1, repeat('a', 64), 'LIVE', 'channel-status', 'stream-status', 'status', '{}'::jsonb) RETURNING id",
);
const INSERT_UNITLESS_DELIVERY: Statement = Statement::asset(
    "INSERT INTO alarm_dispatch_deliveries (event_id, room_id, dedupe_key, status, next_attempt_at, dlq_at, sent_at)
     VALUES ($1, 'room-unitless', 'unitless-' || $2, $2, now(), now(), now())",
);
const INSERT_STATUS_UNIT: Statement = Statement::asset(
    "INSERT INTO alarm_dispatch_send_units (unit_key, dispatch_group_key, room_id, client_request_id)
     VALUES (repeat('c', 64), 'status-group', 'room-status', 'status-check-request') RETURNING id",
);
const INSERT_SENT_DELIVERY: Statement = Statement::asset(
    "INSERT INTO alarm_dispatch_deliveries (event_id, room_id, dedupe_key, dispatch_group_key, send_unit_id, status, sent_at)
     VALUES ($1, 'room-status', 'status-check', 'status-group', $2, 'sent', now())",
);
const SHADOW_DELIVERIES: Statement =
    Statement::asset("UPDATE alarm_dispatch_deliveries SET status = 'shadowed'");
const PINNED: &str =
    "request_body = 'body', request_route = 'text', request_body_hash = repeat('a', 64),
    request_delivery_ids = ARRAY[1]::BIGINT[], base_client_request_id = client_request_id";

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn acl_room_ids_must_be_canonical_signed_64_bit_chat_ids() {
    let database = TestDatabase::new().await;
    let lease = lease(&database).await;
    for room in ["-9223372036854775808", "9223372036854775807", "0", "-42"] {
        lease
            .execute(&INSERT_ACL_ROOM, &[&room])
            .await
            .unwrap_or_else(|error| panic!("{room}: {error}"));
    }
    for room in [
        "홀로라이브 알림방",
        "0123",
        "-0",
        "9223372036854775808",
        "room-a",
    ] {
        let result = lease.execute(&INSERT_ACL_ROOM, &[&room]).await;
        rejected(result, &SqlState::CHECK_VIOLATION, room);
    }
}

struct Handoff {
    name: &'static str,
    accepted: bool,
    pinned: bool,
    set: &'static str,
}

const fn case(name: &'static str, accepted: bool, pinned: bool, set: &'static str) -> Handoff {
    Handoff {
        name,
        accepted,
        pinned,
        set,
    }
}

const SEND_UNIT_CASES: [Handoff; 8] = [
    case(
        "unpinned without handoff",
        true,
        false,
        "request_generation = 0",
    ),
    case(
        "awaiting handoff check",
        true,
        true,
        "handoff_request_id = 'iris-1', handoff_next_check_at = now()",
    ),
    case(
        "handoff checked",
        true,
        true,
        "handoff_request_id = 'iris-1', handoff_checked_at = now()",
    ),
    case(
        "request id without pinned request",
        false,
        false,
        "handoff_request_id = 'iris-1'",
    ),
    case("empty request id", false, true, "handoff_request_id = ''"),
    case(
        "next check without request id",
        false,
        true,
        "handoff_next_check_at = now()",
    ),
    case(
        "checked without request id",
        false,
        true,
        "handoff_checked_at = now()",
    ),
    case(
        "next check after checked",
        false,
        true,
        "handoff_request_id = 'iris-1', handoff_next_check_at = now(), handoff_checked_at = now()",
    ),
];
const SEND_REQUEST_CASES: [Handoff; 8] = [
    case("without handoff", true, false, "generation = 0"),
    case(
        "awaiting handoff check",
        true,
        false,
        "handoff_request_id = 'iris-1', handoff_next_check_at = now()",
    ),
    case(
        "handoff checked",
        true,
        false,
        "handoff_request_id = 'iris-1', handoff_checked_at = now()",
    ),
    case(
        "empty request id",
        false,
        false,
        "handoff_request_id = '', handoff_next_check_at = now()",
    ),
    case(
        "request id without check state",
        false,
        false,
        "handoff_request_id = 'iris-1'",
    ),
    case(
        "next check without request id",
        false,
        false,
        "handoff_next_check_at = now()",
    ),
    case(
        "checked without request id",
        false,
        false,
        "handoff_checked_at = now()",
    ),
    case(
        "next check after checked",
        false,
        false,
        "handoff_request_id = 'iris-1', handoff_next_check_at = now(), handoff_checked_at = now()",
    ),
];

impl Handoff {
    fn assignments(&self) -> String {
        if self.pinned {
            format!("{PINNED}, {}", self.set)
        } else {
            self.set.to_owned()
        }
    }

    #[track_caller]
    fn judge(&self, result: Result<(), Error>) {
        if self.accepted {
            result.unwrap_or_else(|error| panic!("{}: {error}", self.name));
        } else {
            rejected(result, &SqlState::CHECK_VIOLATION, self.name);
        }
    }
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn alarm_send_unit_handoff_columns_keep_their_shape() {
    let database = TestDatabase::new().await;
    let lease = lease(&database).await;
    for (index, case) in SEND_UNIT_CASES.iter().enumerate() {
        let key = format!("hololive-alarm:baseline-{index}");
        let unit: i64 = lease
            .query_one(&INSERT_SEND_UNIT, &[&key])
            .await
            .expect("insert send unit")
            .get(0);
        let update = format!(
            "UPDATE alarm_dispatch_send_units SET {} WHERE id = {unit}",
            case.assignments()
        );
        case.judge(lease.batch_execute(&update).await);
    }
    assert_eq!(
        texts(&lease, &SEND_UNIT_SHAPE).await,
        ["chk_alarm_send_unit_handoff_shape:true"]
    );
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn youtube_send_request_handoff_columns_keep_their_shape() {
    let database = TestDatabase::new().await;
    let lease = lease(&database).await;
    for (index, case) in SEND_REQUEST_CASES.iter().enumerate() {
        let base = format!("youtube:baseline-{index}");
        lease
            .execute(&INSERT_SEND_REQUEST, &[&base])
            .await
            .expect("insert send request");
        let update = format!(
            "UPDATE youtube_notification_send_request SET {} WHERE base_id = '{base}'",
            case.assignments()
        );
        case.judge(lease.batch_execute(&update).await);
    }
    assert_eq!(
        texts(&lease, &SEND_REQUEST_SHAPE).await,
        ["chk_youtube_send_request_handoff_shape:true"]
    );
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn alarm_deliveries_require_a_send_unit_and_a_known_status() {
    let database = TestDatabase::new().await;
    let lease = lease(&database).await;
    let event: i64 = lease
        .query_one(&INSERT_EVENT, &[&"status-check"])
        .await
        .expect("insert event")
        .get(0);
    for status in ["pending", "dlq", "sent"] {
        let result = lease
            .execute(&INSERT_UNITLESS_DELIVERY, &[&event, &status])
            .await;
        let refused = rejected(result, &SqlState::NOT_NULL_VIOLATION, status);
        assert_eq!(refused.column(), Some("send_unit_id"), "{status}");
    }
    let unit: i64 = lease
        .query_one(&INSERT_STATUS_UNIT, &[])
        .await
        .expect("insert send unit")
        .get(0);
    lease
        .execute(&INSERT_SENT_DELIVERY, &[&event, &unit])
        .await
        .expect("insert sent delivery");
    let refused = rejected(
        lease.execute(&SHADOW_DELIVERIES, &[]).await,
        &SqlState::CHECK_VIOLATION,
        "shadowed",
    );
    assert_eq!(
        refused.constraint(),
        Some("alarm_dispatch_deliveries_status_check")
    );
}
