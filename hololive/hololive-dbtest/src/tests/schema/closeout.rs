use hololive_shared::postgres::{Error, IsolationLevel, Lease, Querier, Statement, TxOptions};
use tokio_postgres::types::ToSql;

use super::lease;
use crate::TestDatabase;

const RECEIPT: &str = "123e4567-e89b-42d3-a456-426614174000";
const CLOSEOUT: Statement = Statement::asset(
    "SELECT record_alarm_dispatch_closeout($1::text::uuid, $2, $3::bigint[], $4, 'reviewer', 'provider outcome reviewed; no replay')",
);
const SEED_EVENT: Statement = Statement::asset(
    "INSERT INTO alarm_dispatch_events (event_key, payload_hash, alarm_type, channel_id, stream_id, category, payload)
     VALUES ($1, repeat('a', 64), 'LIVE', $1 || '-channel', $1 || '-stream', 'closeout', '{\"message\":\"private-payload-marker\"}'::jsonb)
     RETURNING id",
);
const SEED_UNIT: Statement = Statement::asset(
    "INSERT INTO alarm_dispatch_send_units (unit_key, dispatch_group_key, room_id, client_request_id)
     VALUES (encode(sha256(convert_to($1, 'UTF8')), 'hex'), $1, 'closeout-room', $1) RETURNING id",
);
const SEED_DELIVERY: Statement = Statement::asset(
    "INSERT INTO alarm_dispatch_deliveries (event_id, room_id, dedupe_key, status, sent_at, quarantined_at, send_unit_id,
        dispatch_group_key, delivery_context, last_error_code, last_error)
     SELECT $1, 'closeout-room', $2, $3::text, CASE WHEN $6 THEN now() END,
        CASE WHEN $3::text = 'quarantined' THEN now() END, unit.id, unit.dispatch_group_key,
        '{\"message\":\"private-context-marker\"}'::jsonb, $5, 'private-error-marker'
     FROM alarm_dispatch_send_units AS unit WHERE unit.id = $4 RETURNING id",
);
const UNIT_ROWS: Statement = Statement::asset(
    "SELECT jsonb_agg(to_jsonb(delivery) ORDER BY delivery.id)::text FROM alarm_dispatch_deliveries AS delivery WHERE send_unit_id = $1",
);
const SNAPSHOT: Statement = Statement::asset(
    "SELECT target_ids, original_sha256 FROM alarm_dispatch_closeout_snapshot($1)",
);
const RECEIPT_TEXT: Statement = Statement::asset(
    "SELECT to_jsonb(receipt)::text FROM alarm_dispatch_closeout_receipts AS receipt WHERE receipt_id = $1::text::uuid",
);
const RECEIPT_COUNT: Statement = Statement::asset(
    "SELECT count(*) FROM alarm_dispatch_closeout_receipts WHERE receipt_id = $1::text::uuid",
);
const DELETE_UNIT: Statement =
    Statement::asset("DELETE FROM alarm_dispatch_deliveries WHERE send_unit_id = $1");

const PRIVATE_MARKERS: [&str; 4] = [
    "private-payload-marker",
    "private-context-marker",
    "private code marker",
    "private-error-marker",
];

struct Quarantine {
    unit: i64,
    first: i64,
    second: i64,
    ids: Vec<i64>,
    digest: String,
    original: String,
}

struct Seed<'a> {
    event: i64,
    unit: i64,
    key: &'a str,
    status: &'a str,
    code: &'a str,
    sent: bool,
}

struct Review<'a> {
    receipt: &'a str,
    delivery: i64,
    ids: &'a [i64],
    digest: &'a str,
}

impl Quarantine {
    fn review<'a>(&'a self, receipt: &'a str) -> Review<'a> {
        Review {
            receipt,
            delivery: self.first,
            ids: &self.ids,
            digest: &self.digest,
        }
    }
}

async fn delivery(lease: &Lease, seed: Seed<'_>) -> i64 {
    lease
        .query_one(
            &SEED_DELIVERY,
            &[
                &seed.event,
                &seed.key,
                &seed.status,
                &seed.unit,
                &seed.code,
                &seed.sent,
            ],
        )
        .await
        .unwrap_or_else(|error| panic!("{}: {error}", seed.key))
        .get(0)
}

async fn quarantined(lease: &Lease, event: i64, unit: i64, key: &str) -> i64 {
    delivery(
        lease,
        Seed {
            event,
            unit,
            key,
            status: "quarantined",
            code: "private code marker",
            sent: false,
        },
    )
    .await
}

async fn single(lease: &Lease, statement: &Statement, key: &str) -> i64 {
    lease
        .query_one(statement, &[&key])
        .await
        .unwrap_or_else(|error| panic!("{key}: {error}"))
        .get(0)
}

async fn snapshot(lease: &Lease, delivery: i64) -> (Vec<i64>, String) {
    let row = lease
        .query_one(&SNAPSHOT, &[&delivery])
        .await
        .expect("closeout snapshot");
    (row.get(0), row.get(1))
}

async fn seed(lease: &Lease) -> Quarantine {
    let event = single(lease, &SEED_EVENT, "closeout-event").await;
    let unit = single(lease, &SEED_UNIT, "closeout-group").await;
    let first = quarantined(lease, event, unit, "closeout-dedupe-a").await;
    let second = quarantined(lease, event, unit, "closeout-dedupe-b").await;
    let original: String = lease
        .query_one(&UNIT_ROWS, &[&unit])
        .await
        .expect("unit rows")
        .get(0);
    let (ids, digest) = snapshot(lease, first).await;
    Quarantine {
        unit,
        first,
        second,
        ids,
        digest,
        original,
    }
}

async fn record(lease: &mut Lease, review: Review<'_>) -> Result<(), Error> {
    let options = TxOptions {
        isolation: Some(IsolationLevel::Serializable),
        ..TxOptions::default()
    };
    let tx = lease
        .transaction_with(options)
        .await
        .expect("begin serializable");
    let params: [&(dyn ToSql + Sync); 4] = [
        &review.receipt,
        &review.delivery,
        &review.ids,
        &review.digest,
    ];
    match tx.execute(&CLOSEOUT, &params).await {
        Ok(_) => tx.commit().await,
        Err(error) => {
            tx.rollback().await.expect("rollback");
            Err(error)
        }
    }
}

#[track_caller]
fn fails_with<T: std::fmt::Debug>(result: Result<T, Error>, needle: &str) {
    let error = result.expect_err(needle);
    assert!(error.to_string().contains(needle), "{needle}: {error}");
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn closeout_receipts_need_a_serializable_review_of_the_current_snapshot() {
    let database = TestDatabase::new().await;
    let mut lease = lease(&database).await;
    let q = seed(&lease).await;
    assert_eq!(q.ids, [q.first, q.second]);
    assert_eq!(q.digest.len(), 64);
    fails_with(
        lease
            .execute(&CLOSEOUT, &[&RECEIPT, &q.first, &q.ids, &q.digest])
            .await,
        "requires serializable transaction",
    );
    let partial = Review {
        ids: &q.ids[..1],
        ..q.review(RECEIPT)
    };
    fails_with(record(&mut lease, partial).await, "snapshot changed");
    let stale = "0".repeat(64);
    let changed = Review {
        digest: &stale,
        ..q.review(RECEIPT)
    };
    fails_with(record(&mut lease, changed).await, "snapshot changed");
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn closeout_receipts_keep_the_original_rows_and_no_private_text() {
    let database = TestDatabase::new().await;
    let mut lease = lease(&database).await;
    let q = seed(&lease).await;
    record(&mut lease, q.review(RECEIPT))
        .await
        .expect("record closeout");
    let retained: String = lease
        .query_one(&UNIT_ROWS, &[&q.unit])
        .await
        .expect("unit rows")
        .get(0);
    assert_eq!(
        retained, q.original,
        "closeout leaves the quarantined rows untouched"
    );
    let receipt: String = lease
        .query_one(&RECEIPT_TEXT, &[&RECEIPT])
        .await
        .expect("receipt")
        .get(0);
    for private in PRIVATE_MARKERS {
        assert!(!receipt.contains(private), "receipt copies {private}");
    }
    assert!(receipt.contains(&q.digest));
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn closeout_receipts_are_append_only_and_outlive_their_deliveries() {
    let database = TestDatabase::new().await;
    let mut lease = lease(&database).await;
    let q = seed(&lease).await;
    record(&mut lease, q.review(RECEIPT))
        .await
        .expect("record closeout");
    fails_with(
        record(&mut lease, q.review("123e4567-e89b-42d3-a456-426614174001")).await,
        "already has a closeout receipt",
    );
    for statement in [
        "UPDATE alarm_dispatch_closeout_receipts SET reason = 'changed'",
        "DELETE FROM alarm_dispatch_closeout_receipts",
        "TRUNCATE alarm_dispatch_closeout_receipts",
    ] {
        fails_with(lease.batch_execute(statement).await, "append-only");
    }
    lease
        .execute(&DELETE_UNIT, &[&q.unit])
        .await
        .expect("retention deletes deliveries");
    let receipts: i64 = lease
        .query_one(&RECEIPT_COUNT, &[&RECEIPT])
        .await
        .expect("receipts")
        .get(0);
    assert_eq!(receipts, 1);
}

async fn handoff_closeout(
    lease: &mut Lease,
    event: i64,
    key: &str,
    status: &str,
) -> Result<(), Error> {
    let unit = single(lease, &SEED_UNIT, key).await;
    let target = delivery(
        lease,
        Seed {
            event,
            unit,
            key,
            status,
            code: "handoff_unconfirmed",
            sent: true,
        },
    )
    .await;
    let (ids, digest) = snapshot(lease, target).await;
    let receipt = format!("123e4567-e89b-42d3-a456-4266{target:08x}");
    record(
        lease,
        Review {
            receipt: &receipt,
            delivery: target,
            ids: &ids,
            digest: &digest,
        },
    )
    .await
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn closeout_receipts_accept_only_quarantined_handoff_failures() {
    let database = TestDatabase::new().await;
    let mut lease = lease(&database).await;
    let event = single(&lease, &SEED_EVENT, "handoff-event").await;
    handoff_closeout(&mut lease, event, "handoff-quarantined", "quarantined")
        .await
        .expect("quarantined handoff closes out");
    fails_with(
        handoff_closeout(&mut lease, event, "handoff-sent", "sent").await,
        "requires only quarantined",
    );
}
