use std::time::{Duration, Instant};

use hololive_db::postgres::{Pool, Querier, Statement};
use hololive_dbtest::TestDatabase;
use time::OffsetDateTime;

use crate::photosync::Repository;

pub(super) const ROLE: &str = "hololive_runtime";
const SEED: Statement = Statement::asset(
    "INSERT INTO members (slug, channel_id, english_name, status, is_graduated, aliases, org, sync_source, photo, photo_updated_at) VALUES ('photo-null', 'UC_PHOTO_NULL', 'Photo Null', 'active', false, '{\"ko\":[],\"ja\":[]}', 'Hololive', 'manual', NULL, NULL), ('photo-stale', 'UC_PHOTO_STALE', 'Photo Stale', 'active', false, '{\"ko\":[],\"ja\":[]}', 'Hololive', 'manual', 'old', $1), ('photo-fresh', 'UC_PHOTO_FRESH', 'Photo Fresh', 'active', false, '{\"ko\":[],\"ja\":[]}', 'Hololive', 'manual', 'fresh', $2), ('photo-no-channel', NULL, 'Photo No Channel', 'active', false, '{\"ko\":[],\"ja\":[]}', 'Hololive', 'manual', NULL, NULL)",
);
const PHOTO: Statement =
    Statement::asset("SELECT photo, photo_updated_at FROM members WHERE channel_id = $1");

pub(super) struct Fixture {
    _db: TestDatabase,
    pub admin: Pool,
    pub pool: Pool,
}

pub(super) async fn fixture() -> Fixture {
    let db = TestDatabase::new().await;
    let admin = db.pool().clone();
    let pool = db.open_role_pool(ROLE).await;
    let now = OffsetDateTime::now_utc();
    admin
        .acquire_until(Instant::now() + Duration::from_secs(10))
        .await
        .expect("admin lease")
        .execute(&SEED, &[&(now - Duration::from_hours(2)), &now])
        .await
        .expect("seed members");
    Fixture {
        _db: db,
        admin,
        pool,
    }
}

pub(super) async fn photo(
    pool: &Pool,
    channel_id: &str,
) -> (Option<String>, Option<OffsetDateTime>) {
    let row = pool
        .acquire_until(Instant::now() + Duration::from_secs(10))
        .await
        .expect("lease")
        .query_one(&PHOTO, &[&channel_id])
        .await
        .expect("photo row");
    (row.get(0), row.get(1))
}

#[tokio::test]
async fn photo_updates_and_stale_selection_keep_go_semantics() {
    let fx = fixture().await;
    let repository = Repository::new(fx.pool.clone());
    let at = OffsetDateTime::now_utc();

    let url = "https://example.com/photo=s1024";
    assert_eq!(
        repository
            .update_photo("UC_PHOTO_NULL", url, at)
            .await
            .expect("update"),
        1
    );
    assert_eq!(
        repository
            .update_photo("UC_PHOTO_REMOVED", url, at)
            .await
            .expect("removed"),
        0
    );
    let needing = repository
        .needing_sync(OffsetDateTime::now_utc() - Duration::from_hours(1))
        .await
        .expect("needing sync");

    let (stored, updated_at) = photo(&fx.admin, "UC_PHOTO_NULL").await;
    assert_eq!(stored.as_deref(), Some("https://example.com/photo=s1024"));
    assert!(updated_at.is_some());
    assert!(needing.iter().any(|id| id == "UC_PHOTO_STALE"));
    assert!(
        !needing
            .iter()
            .any(|id| id == "UC_PHOTO_FRESH" || id == "UC_PHOTO_NULL")
    );
}
