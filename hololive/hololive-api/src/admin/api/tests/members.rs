use std::sync::Arc;

use hololive_shared::postgres::{Querier, Statement};
use http::Method;
use serde_json::{Value, json};
use tokio::task::JoinSet;

use super::harness::{Answer, Harness};

const ROWS: Statement = Statement::asset("SELECT count(*) FROM members WHERE slug = $1");

async fn rows(harness: &Harness, slug: &str) -> i64 {
    let lease = harness.admin.acquire().await.expect("lease");
    lease
        .query_one(&ROWS, &[&slug])
        .await
        .expect("count")
        .get(0)
}

async fn concurrently(harness: &Arc<Harness>, bodies: &[Value]) -> Vec<Answer> {
    let mut set = JoinSet::new();
    for body in bodies {
        let harness = Arc::clone(harness);
        let body = body.to_string();
        set.spawn(async move {
            harness
                .send(Method::POST, "/api/holo/members", Some(&body))
                .await
        });
    }
    set.join_all().await
}

async fn stop(harness: Arc<Harness>) {
    Arc::into_inner(harness).expect("sole harness").stop().await;
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn concurrent_identical_creates_store_one_row_and_one_change() {
    let harness = Arc::new(Harness::new().await);
    let request = json!({"name": "Concurrent Member"});
    let answers = concurrently(&harness, &vec![request.clone(); 6]).await;
    let created: Vec<Value> = answers
        .iter()
        .map(|answer| {
            assert_eq!(answer.status, 201, "{:?}", answer.body);
            answer.json()
        })
        .collect();
    let id = created[0]["memberId"].clone();
    assert!(
        created
            .iter()
            .all(|body| body["memberId"] == id && body["persisted"] == true)
    );
    let fresh = created
        .iter()
        .filter(|body| body["replayed"] == false)
        .count();
    assert_eq!(fresh, 1);
    assert_eq!(rows(&harness, "Concurrent Member").await, 1);
    let again = harness
        .send(
            Method::POST,
            "/api/holo/members",
            Some(&request.to_string()),
        )
        .await;
    assert_eq!(again.status, 201);
    let again = again.json();
    assert_eq!(
        (
            &again["memberId"],
            &again["replayed"],
            &again["cacheSynced"]
        ),
        (&id, &json!(true), &json!(true))
    );
    let id = i32::try_from(id.as_i64().expect("id")).expect("i32");
    assert_eq!(harness.changed(), [id]);
    stop(harness).await;
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn concurrent_different_creates_conflict_after_one_row() {
    let harness = Arc::new(Harness::new().await);
    let answers = concurrently(
        &harness,
        &[
            json!({"name": "Concurrent Conflict", "channelId": "first-channel"}),
            json!({"name": "Concurrent Conflict", "channelId": "second-channel"}),
        ],
    )
    .await;
    let mut statuses: Vec<u16> = answers.iter().map(|answer| answer.status).collect();
    statuses.sort_unstable();
    assert_eq!(statuses, [201, 409]);
    let conflict = answers
        .iter()
        .find(|answer| answer.status == 409)
        .expect("conflict");
    assert_eq!(
        conflict.json(),
        json!({"error": "Member already exists with different values"})
    );
    assert_eq!(rows(&harness, "Concurrent Conflict").await, 1);
    assert_eq!(harness.changed().len(), 1);
    stop(harness).await;
}
