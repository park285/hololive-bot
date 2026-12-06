use http::Method;
use serde::Deserialize;
use serde_json::Value;

use time::Duration;
use time::macros::datetime;

use hololive_shared::postgres::Querier;
use time::OffsetDateTime;

use super::harness::{Harness, Sent, Setup};
use super::posters::{candidate, extracted};
use crate::scheduleposter::{Store, Week};

#[derive(Deserialize)]
struct Step {
    method: String,
    path: String,
    body: Option<String>,
    #[serde(default)]
    sent_type: Option<String>,
    status: u16,
    content_type: String,
    cache: String,
    response: String,
}

const CLOCKS: [&str; 6] = [
    "observedAt",
    "updatedAt",
    "createdAt",
    "reviewedAt",
    "nextAttemptAt",
    "cancelledAt",
];
const CAPTURED: &str = "2026-12-06";

fn normalize(value: &mut Value) {
    match value {
        Value::Object(fields) => {
            for (key, field) in fields.iter_mut() {
                let live = field.as_str().is_some_and(|clock| clock >= CAPTURED);
                if CLOCKS.contains(&key.as_str()) && live {
                    *field = Value::from("<clock>");
                } else {
                    normalize(field);
                }
            }
        }
        Value::Array(items) => items.iter_mut().for_each(normalize),
        _ => {}
    }
}

fn parsed(text: &[u8]) -> Value {
    let mut value: Value = serde_json::from_slice(text).expect("json");
    normalize(&mut value);
    value
}

async fn replay(harness: &Harness, steps: &[Step]) {
    let mut member_id = String::new();
    for (index, step) in steps.iter().enumerate() {
        let path = step.path.replace("{id}", &member_id);
        let method = Method::from_bytes(step.method.as_bytes()).expect("method");
        let sent = step.body.as_deref().map(|text| Sent {
            text,
            media: step.sent_type.as_deref().unwrap_or("application/json"),
        });
        let answer = harness.send_as(method, &path, sent).await;
        let label = format!("#{index} {} {path}", step.method);
        assert_eq!(answer.status, step.status, "{label}: {:?}", answer.body);
        assert_eq!(
            parsed(&answer.body),
            parsed(step.response.as_bytes()),
            "{label}"
        );
        assert_eq!(answer.header("content-type"), step.content_type, "{label}");
        assert_eq!(answer.header("cache-control"), step.cache, "{label}");
        if member_id.is_empty() && answer.status == 201 {
            member_id = answer.json()["memberId"].to_string();
        }
    }
}

#[tokio::test]
async fn admin_routes_replay_the_go_handler_vectors() {
    let harness = Harness::new().await;
    let steps: Vec<Step> = serde_json::from_str(include_str!("go_vectors.json")).expect("steps");
    replay(&harness, &steps).await;
    assert_eq!(harness.changed(), vec![28, 31, 32, 28, 28, 28, 28]);
    harness.stop().await;
}

#[tokio::test]
async fn poster_routes_replay_the_go_handler_vectors() {
    let harness = Harness::new().await;
    let store = Store::new(harness.admin.clone());
    let posted_at = datetime!(2026-11-09 03:00 UTC);
    store
        .insert_candidates(&[candidate(101, posted_at)], false)
        .await
        .expect("insert");
    store
        .insert_candidates(&[candidate(102, posted_at + Duration::days(6))], false)
        .await
        .expect("insert");
    let start = datetime!(2026-11-09 00:00 UTC).date();
    let week = Week::new(start, start + Duration::days(6)).expect("week");
    store.confirm(101, 1, week).await.expect("confirm");
    extracted(&harness, 101, posted_at + Duration::hours(1)).await;
    let steps: Vec<Step> =
        serde_json::from_str(include_str!("go_poster_vectors.json")).expect("steps");
    replay(&harness, &steps).await;
    harness.stop().await;
}

#[tokio::test]
async fn settings_names_streams_and_body_edges_replay_the_go_vectors() {
    let harness = Harness::new().await;
    let steps: Vec<Step> =
        serde_json::from_str(include_str!("go_settings_vectors.json")).expect("steps");
    replay(&harness, &steps).await;
    let named: Vec<String> = harness
        .alarm_paths()
        .into_iter()
        .filter(|call| call.contains("room-name"))
        .collect();
    assert_eq!(named.len(), 3, "{named:?}");
    harness.stop().await;
}

fn mid_week() -> OffsetDateTime {
    datetime!(2026-11-10 03:00 UTC)
}

#[tokio::test]
async fn seeded_poster_and_dispatch_success_paths_replay_the_go_vectors() {
    let harness = Harness::with(Setup {
        now: mid_week,
        ..Setup::default()
    })
    .await;
    let lease = harness.admin.acquire().await.expect("lease");
    lease
        .batch_execute(include_str!("go_success_seed.sql"))
        .await
        .expect("seed");
    drop(lease);
    let steps: Vec<Step> =
        serde_json::from_str(include_str!("go_success_vectors.json")).expect("steps");
    replay(&harness, &steps).await;
    harness.stop().await;
}
