use std::time::{Duration, SystemTime, UNIX_EPOCH};

use hololive_dbtest::TestDatabase;
use hololive_shared::postgres::{Pool, Querier, Statement};
use hololive_shared::secret::Secret;
use hololive_shared::xspaces::{Cipher, Cookies, Error, ErrorCode, SealError, Sessions};

use super::{StartError, Starts};
use crate::dispatch::payload::XSpace;

pub(super) const ROLE: &str = "hololive_alarm_worker";
pub(super) const SESSION_STATE: Statement =
    Statement::asset(include_str!("tests/session_state.sql"));
const ACTIVE_CIPHERTEXT: Statement = Statement::asset(include_str!("tests/active_ciphertext.sql"));
const REPLACE_ACTIVE: Statement =
    Statement::asset(include_str!("tests/replace_active_ciphertext.sql"));
const INSERT_GO_START: Statement = Statement::asset(include_str!("tests/insert_go_start.sql"));

pub(super) fn cookies(auth: char, csrf: char) -> Cookies {
    Cookies::new(
        Secret::new(auth.to_string().repeat(40)),
        Secret::new(csrf.to_string().repeat(64)),
    )
    .expect("valid cookies")
}

pub(super) fn sessions(pool: &Pool, fill: u8) -> Sessions {
    Sessions::new(pool.clone(), Cipher::new(&[fill; 32]).expect("32-byte key"))
}

pub(super) async fn session_state(pool: &Pool) -> [String; 4] {
    let lease = pool.acquire().await.expect("lease");
    let row = lease
        .query_one(&SESSION_STATE, &[])
        .await
        .expect("session row");
    [0, 1, 2, 3].map(|index| row.get(index))
}

fn micros(at: SystemTime) -> SystemTime {
    let since = at.duration_since(UNIX_EPOCH).expect("after epoch");
    UNIX_EPOCH + Duration::from_micros(u64::try_from(since.as_micros()).expect("micros fit"))
}

#[tokio::test(flavor = "multi_thread")]
async fn candidates_are_fenced_by_revision() {
    let db = TestDatabase::new().await;
    let store = sessions(db.pool(), 1);
    let first = cookies('a', 'b');
    assert!(store.submit(&first, 0).await.expect("first submit"));
    assert!(!store.submit(&first, 0).await.expect("stale submit"));
    let snapshot = store.snapshot().await.expect("snapshot");
    assert_eq!(snapshot.active, None);
    assert_eq!(snapshot.candidate.as_ref(), Some(&first));
    assert!(store.promote(snapshot.revision).await.expect("promote"));

    let next = cookies('c', 'd');
    assert!(store.submit(&next, 1).await.expect("second submit"));
    assert!(store.reject(2).await.expect("reject"));
    let snapshot = store.snapshot().await.expect("snapshot after reject");
    assert_eq!(snapshot.active.as_ref(), Some(&first));
    assert_eq!(snapshot.candidate, None);

    assert!(store.submit(&next, 2).await.expect("third submit"));
    assert!(!store.promote(2).await.expect("stale promote"));
    assert!(store.promote(3).await.expect("promote third"));
    let now = SystemTime::now();
    assert!(
        !store
            .observe(1, Some(ErrorCode::Authentication), now)
            .await
            .expect("stale observe")
    );
    assert!(
        !store
            .observe(1, Some(ErrorCode::AuthenticationPending), now)
            .await
            .expect("stale observe")
    );
    assert_eq!(session_state(db.pool()).await[0], "connected");
}

#[tokio::test(flavor = "multi_thread")]
async fn sealed_session_hides_cookies_and_detects_tampering() {
    let db = TestDatabase::new().await;
    let store = sessions(db.pool(), 2);
    assert!(store.submit(&cookies('c', 'd'), 0).await.expect("submit"));
    assert!(store.promote(1).await.expect("promote"));
    let lease = db.pool().acquire().await.expect("lease");
    let mut sealed: Vec<u8> = lease
        .query_one(&ACTIVE_CIPHERTEXT, &[])
        .await
        .expect("ciphertext")
        .get(0);
    let token = "c".repeat(40);
    assert!(
        !sealed
            .windows(token.len())
            .any(|window| window == token.as_bytes())
    );
    let last = sealed.last_mut().expect("non-empty ciphertext");
    *last ^= 1;
    lease
        .execute(&REPLACE_ACTIVE, &[&sealed])
        .await
        .expect("tamper");
    assert!(matches!(
        store.snapshot().await,
        Err(Error::Seal(SealError::Decrypt))
    ));
}

#[tokio::test(flavor = "multi_thread")]
async fn pending_authentication_survives_a_new_store() {
    let db = TestDatabase::new().await;
    let store = sessions(db.pool(), 3);
    let active = cookies('a', 'b');
    assert!(store.submit(&active, 0).await.expect("submit"));
    assert!(store.promote(1).await.expect("promote"));
    let next = micros(SystemTime::now() + Duration::from_secs(120));
    let role = db.open_role_pool(ROLE).await;
    assert!(
        sessions(&role, 3)
            .observe(1, Some(ErrorCode::AuthenticationPending), next)
            .await
            .expect("observe")
    );

    let snapshot = sessions(&role, 3).snapshot().await.expect("snapshot");
    assert_eq!(snapshot.state, "error");
    assert_eq!(snapshot.last_error, "authentication_pending");
    assert_eq!(snapshot.next_check_at, Some(next));
    assert_eq!(snapshot.active, Some(active));
}

#[tokio::test(flavor = "multi_thread")]
async fn a_start_written_by_go_is_reused() {
    let db = TestDatabase::new().await;
    let channel_id = format!("UC{}", "a".repeat(22));
    let go_payload = format!(
        r#"{{"space_id":"1space","creator_id":"123","channel_id":"{channel_id}","title":"최초 제목","started_at":"2026-01-01T09:00:00.123456789+09:00"}}"#
    );
    let lease = db.pool().acquire().await.expect("lease");
    lease
        .execute(&INSERT_GO_START, &[&"1space", &go_payload])
        .await
        .expect("insert Go start");
    let starts = Starts::new(db.open_role_pool(ROLE).await);
    let fresh: XSpace =
        serde_json::from_str(&go_payload.replace("최초 제목", "바뀐 제목")).expect("payload");
    let stored = starts.remember(&fresh).await.expect("remember");
    assert_eq!(stored.title, "최초 제목");
    assert_eq!(
        stored.started_at.to_string(),
        "2026-01-01T09:00:00.123456789+09:00"
    );
    starts.prune().await.expect("prune");

    let moved = XSpace {
        channel_id: format!("UC{}", "b".repeat(22)),
        ..fresh
    };
    assert!(matches!(
        starts.remember(&moved).await,
        Err(StartError::IdentityChanged)
    ));
}
