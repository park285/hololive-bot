use std::sync::Arc;
use std::sync::atomic::{AtomicUsize, Ordering};

use hololive_dbtest::TestDatabase;
use hololive_shared::kakaoroom::{Catalog, Facts, ListError, RoomLister};
use hololive_shared::postgres::{Pool, Querier, Statement};

const ALARM_WORKER: &str = "hololive_alarm_worker";
const RUNTIME: &str = "hololive_runtime";
const PAUSE: Statement = Statement::asset(
    "INSERT INTO kakao_room_delivery_pauses (room_id, reason, paused_at)
     VALUES ($1, 'room_not_joined', now())",
);
const PAUSED: Statement =
    Statement::asset("SELECT count(*) FROM kakao_room_delivery_pauses WHERE room_id = $1");
const STORED: Statement =
    Statement::asset("SELECT room_type, room_link_id FROM kakao_rooms WHERE room_id = $1");

#[derive(Clone, Default)]
struct Listed {
    rooms: Vec<Facts>,
    failing: bool,
    calls: Arc<AtomicUsize>,
}

impl RoomLister for Listed {
    async fn rooms(&self) -> Result<Vec<Facts>, ListError> {
        self.calls.fetch_add(1, Ordering::SeqCst);
        tokio::task::yield_now().await;
        if self.failing {
            return Err("iris rooms unavailable".into());
        }
        Ok(self.rooms.clone())
    }
}

async fn paused(admin: &Pool, room_id: &str) -> i64 {
    let lease = admin.acquire().await.expect("lease");
    lease
        .query_one(&PAUSED, &[&room_id])
        .await
        .expect("count")
        .get(0)
}

async fn stored(admin: &Pool, room_id: &str) -> Option<(String, String)> {
    let lease = admin.acquire().await.expect("lease");
    lease
        .query_opt(&STORED, &[&room_id])
        .await
        .expect("stored room")
        .map(|row| (row.get(0), row.get(1)))
}

#[tokio::test(flavor = "multi_thread")]
async fn the_runtime_role_resumes_paused_delivery() {
    let db = TestDatabase::new().await;
    let lease = db.pool().acquire().await.expect("lease");
    lease.execute(&PAUSE, &[&"room-2"]).await.expect("pause");
    let catalog = Catalog::new(db.open_role_pool(RUNTIME).await, None::<Listed>);
    catalog.observe("room-2", "", "").await;
    assert_eq!(paused(db.pool(), "room-2").await, 0);
    assert_eq!(stored(db.pool(), "room-2").await, None);
}

#[tokio::test(flavor = "multi_thread")]
async fn observed_rooms_survive_a_new_catalog() {
    let db = TestDatabase::new().await;
    let lease = db.pool().acquire().await.expect("lease");
    lease.execute(&PAUSE, &[&"room-1"]).await.expect("pause");
    let catalog = Catalog::new(db.open_role_pool(RUNTIME).await, None::<Listed>);
    catalog.observe(" room-1 ", "OM", " 123 ").await;
    assert_eq!(paused(db.pool(), "room-1").await, 0);
    assert_eq!(
        stored(db.pool(), "room-1").await,
        Some(("OM".to_owned(), "123".to_owned()))
    );
    let worker = Catalog::new(db.open_role_pool(ALARM_WORKER).await, None::<Listed>);
    assert!(worker.open_chat("room-1").await);
    assert!(!worker.open_chat("room-2").await);
}

#[tokio::test(flavor = "multi_thread")]
async fn unknown_rooms_refresh_once_from_iris_and_are_stored() {
    let db = TestDatabase::new().await;
    let lister = Listed {
        rooms: vec![
            Facts::new("room-3", "OD", ""),
            Facts::new("room-4", "MultiChat", ""),
            Facts::new("room-5", "", ""),
        ],
        ..Listed::default()
    };
    let calls = Arc::clone(&lister.calls);
    let catalog = Catalog::new(db.open_role_pool(ALARM_WORKER).await, Some(lister));
    let (first, second) = tokio::join!(catalog.open_chat("room-3"), catalog.open_chat("room-3"));
    assert!(first && second);
    assert_eq!(calls.load(Ordering::SeqCst), 1);
    assert!(!catalog.open_chat("room-4").await);
    assert_eq!(calls.load(Ordering::SeqCst), 1);
    assert_eq!(
        stored(db.pool(), "room-3").await,
        Some(("OD".to_owned(), String::new()))
    );
    assert_eq!(stored(db.pool(), "room-5").await, None);
}

#[tokio::test(flavor = "multi_thread")]
async fn a_failed_listing_reads_as_closed() {
    let db = TestDatabase::new().await;
    let lister = Listed {
        failing: true,
        ..Listed::default()
    };
    let catalog = Catalog::new(db.open_role_pool(ALARM_WORKER).await, Some(lister));
    assert!(!catalog.open_chat("room-6").await);
    assert!(!catalog.open_chat("   ").await);
}

#[tokio::test(flavor = "multi_thread")]
async fn unknown_rooms_respect_refresh_cooldown_and_batch_store_multiple_rooms() {
    let db = TestDatabase::new().await;
    let lister = Listed {
        rooms: vec![
            Facts::new("room-batch-1", "OM", ""),
            Facts::new("room-batch-2", "DirectChat", ""),
        ],
        ..Listed::default()
    };
    let calls = Arc::clone(&lister.calls);
    let catalog = Catalog::new(db.open_role_pool(ALARM_WORKER).await, Some(lister));
    assert!(!catalog.open_chat("room-missing").await);
    assert!(!catalog.open_chat("room-missing").await);
    assert_eq!(calls.load(Ordering::SeqCst), 1);
    assert_eq!(
        stored(db.pool(), "room-batch-1").await,
        Some(("OM".to_owned(), String::new()))
    );
    assert_eq!(
        stored(db.pool(), "room-batch-2").await,
        Some(("DirectChat".to_owned(), String::new()))
    );
}

#[tokio::test(flavor = "multi_thread")]
async fn batch_upsert_keeps_last_duplicate_and_failed_refresh_respects_cooldown() {
    let db = TestDatabase::new().await;
    let lister = Listed {
        rooms: vec![
            Facts::new("room-dup", "DirectChat", ""),
            Facts::new("room-dup", "OM", "999"),
        ],
        ..Listed::default()
    };
    let catalog = Catalog::new(db.open_role_pool(ALARM_WORKER).await, Some(lister));
    assert!(catalog.open_chat("room-dup").await);
    assert_eq!(
        stored(db.pool(), "room-dup").await,
        Some(("OM".to_owned(), "999".to_owned()))
    );

    let failing = Listed {
        failing: true,
        ..Listed::default()
    };
    let calls = Arc::clone(&failing.calls);
    let throttled = Catalog::new(db.open_role_pool(ALARM_WORKER).await, Some(failing));
    assert!(!throttled.open_chat("room-fail-1").await);
    assert!(!throttled.open_chat("room-fail-2").await);
    assert_eq!(calls.load(Ordering::SeqCst), 1);
}

#[tokio::test(flavor = "multi_thread")]
async fn reload_retains_requested_room_when_batch_exceeds_cache_limit() {
    let db = TestDatabase::new().await;
    let mut rooms: Vec<Facts> = (0..4100)
        .map(|index| Facts::new(&format!("room-cap-{index}"), "OM", ""))
        .collect();
    rooms.push(Facts::new("room-cap-last", "OM", ""));
    let lister = Listed {
        rooms,
        ..Listed::default()
    };
    let catalog = Catalog::new(db.open_role_pool(ALARM_WORKER).await, Some(lister));
    assert!(catalog.open_chat("room-cap-0").await);
    assert!(catalog.open_chat("room-cap-last").await);
}
