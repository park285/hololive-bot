use std::sync::Arc;

use hololive_shared::postgres::{Querier, Statement};
use http::Method;
use serde_json::{Value, json};
use tokio::task::JoinSet;

use super::super::MemberChange;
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

const KO_ALIASES: Statement =
    Statement::asset("SELECT (aliases -> 'ko')::text FROM members WHERE slug = $1");

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn aliases_given_at_creation_are_normalized_like_added_ones() {
    let harness = Harness::new().await;
    let body = json!({"name": "Alias Member", "aliases": {"ko": ["  페코  라 ", "페코 라"]}});
    let created = harness
        .send(Method::POST, "/api/holo/members", Some(&body.to_string()))
        .await;
    assert_eq!(created.status, 201, "{:?}", created.body);
    let id = created.json()["memberId"].clone();
    let removal = json!({"type": "ko", "alias": "페코 라"}).to_string();
    let removed = harness
        .send(
            Method::DELETE,
            &format!("/api/holo/members/{id}/aliases"),
            Some(&removal),
        )
        .await;
    assert_eq!(removed.status, 200, "{:?}", removed.body);
    let member_id = i32::try_from(id.as_i64().expect("member id")).expect("i32 member id");
    assert_eq!(
        harness.changes(),
        [
            MemberChange::Profile(member_id),
            MemberChange::Aliases(member_id)
        ]
    );
    let lease = harness.admin.acquire().await.expect("lease");
    let stored: String = lease
        .query_one(&KO_ALIASES, &[&"Alias Member"])
        .await
        .expect("aliases")
        .get(0);
    drop(lease);
    assert_eq!(stored, "[]");
    harness.stop().await;
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn changes_to_a_missing_member_are_not_found() {
    let harness = Harness::new().await;
    let requests = [
        (
            Method::PATCH,
            "/api/holo/members/99999/graduation",
            r#"{"isGraduated":true}"#,
        ),
        (
            Method::PATCH,
            "/api/holo/members/99999/name",
            r#"{"name":"x"}"#,
        ),
        (
            Method::PATCH,
            "/api/holo/members/99999999999/name",
            r#"{"name":"x"}"#,
        ),
        (
            Method::POST,
            "/api/holo/members/99999/aliases",
            r#"{"type":"ko","alias":"x"}"#,
        ),
        (
            Method::DELETE,
            "/api/holo/members/99999/aliases",
            r#"{"type":"ko","alias":"x"}"#,
        ),
    ];
    for (method, path, body) in requests {
        let answer = harness.send(method.clone(), path, Some(body)).await;
        assert_eq!(
            (answer.status, answer.json()),
            (404, json!({"error": "member not found"})),
            "{method} {path}"
        );
    }
    harness.stop().await;
}

const LOCK_MEMBER: Statement = Statement::asset("SELECT id FROM members WHERE id = $1 FOR UPDATE");
const NAME_OF: Statement = Statement::asset("SELECT english_name FROM members WHERE id = $1");

async fn stored_name(harness: &Harness, id: i32) -> String {
    let lease = harness.admin.acquire().await.expect("lease");
    lease
        .query_one(&NAME_OF, &[&id])
        .await
        .expect("name")
        .get(0)
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn a_rename_whose_client_disconnects_still_commits_and_notifies() {
    let harness = Harness::new().await;
    let created = harness
        .send(
            Method::POST,
            "/api/holo/members",
            Some(r#"{"name":"Abandoned Rename"}"#),
        )
        .await;
    let id = i32::try_from(created.json()["memberId"].as_i64().expect("id")).expect("i32");
    let mut blocker = harness.admin.acquire().await.expect("lease");
    let tx = blocker.transaction().await.expect("begin");
    tx.query_one(&LOCK_MEMBER, &[&id]).await.expect("lock");
    let path = format!("/api/holo/members/{id}/name");
    let rename = harness.send(Method::PATCH, &path, Some(r#"{"name":"Renamed"}"#));
    let abandoned = tokio::time::timeout(std::time::Duration::from_millis(300), rename).await;
    assert!(abandoned.is_err(), "the rename must wait for the row lock");
    tx.commit().await.expect("release");
    drop(blocker);
    let deadline = tokio::time::Instant::now() + std::time::Duration::from_secs(5);
    while harness.changed().len() < 2 && tokio::time::Instant::now() < deadline {
        tokio::time::sleep(std::time::Duration::from_millis(50)).await;
    }
    assert_eq!(
        (stored_name(&harness, id).await, harness.changed()),
        ("Renamed".to_owned(), vec![id, id])
    );
    harness.stop().await;
}
