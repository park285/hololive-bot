use hololive_db::postgres::{Querier, Statement};

use std::collections::HashMap;
use std::sync::{Mutex, PoisonError};
use std::time::{Duration, Instant};
use tokio_util::sync::CancellationToken;

use super::repository::{fixture, photo};
use crate::photosync::{
    Attempts, Error, Photos, PhotosUpdated, Repository, Service, Synced, update_each,
    upgrade_resolution,
};

const FRESHEN: Statement =
    Statement::asset("UPDATE members SET photo = 'fresh', photo_updated_at = now()");

#[derive(Default)]
struct Stub {
    photos: HashMap<String, String>,
    fail: bool,
    calls: Mutex<u32>,
}

impl Photos for Stub {
    fn channel_photos(
        &self,
    ) -> impl Future<Output = Result<HashMap<String, String>, hololive_holodex::Error>> + Send {
        *self.calls.lock().unwrap_or_else(PoisonError::into_inner) += 1;
        std::future::ready(if self.fail {
            Err(hololive_holodex::Error::CircuitOpen)
        } else {
            Ok(self.photos.clone())
        })
    }
}

impl Stub {
    fn calls(&self) -> u32 {
        *self.calls.lock().unwrap_or_else(PoisonError::into_inner)
    }
}

#[derive(Default)]
struct Seen(Mutex<Vec<Vec<String>>>);

impl PhotosUpdated for &Seen {
    async fn photos_updated(&self, channel_ids: &[String]) {
        self.0
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .push(channel_ids.to_vec());
    }
}

fn stub(photos: &[(&str, &str)]) -> Stub {
    Stub {
        photos: photos
            .iter()
            .map(|(id, url)| ((*id).to_owned(), (*url).to_owned()))
            .collect(),
        ..Stub::default()
    }
}

#[tokio::test]
async fn sync_stores_upgraded_photos_only_for_targets_holodex_knows() {
    let fx = fixture().await;
    let seen = Seen::default();
    let photos = stub(&[
        ("UC_PHOTO_NULL", "https://example.com/avatar=s88-c-k"),
        ("UC_ELSEWHERE", "https://example.com/other=s88"),
    ]);
    let service = Service::new(photos, Repository::new(fx.pool.clone()), &seen);

    let synced = service.sync().await.expect("sync");

    assert_eq!(synced.updated, ["UC_PHOTO_NULL"]);
    assert_eq!(synced.failed, 0);
    assert!(synced.targets >= 2);
    assert_eq!(
        photo(&fx.admin, "UC_PHOTO_NULL").await.0.as_deref(),
        Some("https://example.com/avatar=s1024-c-k")
    );
    assert_eq!(
        photo(&fx.admin, "UC_PHOTO_STALE").await.0.as_deref(),
        Some("old")
    );
    assert_eq!(
        *seen.0.lock().unwrap_or_else(PoisonError::into_inner),
        [vec!["UC_PHOTO_NULL".to_owned()]]
    );
}

#[tokio::test]
async fn sync_without_stale_members_does_not_ask_holodex() {
    let fx = fixture().await;
    fx.admin
        .acquire_until(Instant::now() + Duration::from_secs(10))
        .await
        .expect("lease")
        .execute(&FRESHEN, &[])
        .await
        .expect("freshen");
    let service = Service::new(stub(&[]), Repository::new(fx.pool.clone()), ());

    let synced = service.sync().await.expect("sync");

    assert_eq!(synced, Synced::default());
    assert_eq!(service.photos.calls(), 0);
}

#[tokio::test]
async fn holodex_failures_fail_the_sync_without_touching_members() {
    let fx = fixture().await;
    let failing = Stub {
        fail: true,
        ..Stub::default()
    };
    let before = photo(&fx.admin, "UC_PHOTO_STALE").await;
    let seen = Seen::default();
    let mut service = Service::new(failing, Repository::new(fx.pool.clone()), &seen);
    service.stale = Duration::from_hours(1);

    let error = service.sync().await.expect_err("holodex failure");

    assert_eq!(service.photos.calls(), 1);
    assert!(matches!(error, Error::Photos(_)));
    assert_eq!(error.to_string(), "fetch hololive channel photos");
    assert_eq!(photo(&fx.admin, "UC_PHOTO_NULL").await.0, None);
    assert_eq!(photo(&fx.admin, "UC_PHOTO_STALE").await, before);
    assert!(
        seen.0
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .is_empty()
    );

    service.photos = stub(&[("UC_PHOTO_STALE", "https://example.com/restored=s88")]);
    let synced = service.sync().await.expect("recovered");
    assert_eq!(synced.updated, ["UC_PHOTO_STALE"]);
    assert_eq!(
        photo(&fx.admin, "UC_PHOTO_STALE").await.0.as_deref(),
        Some("https://example.com/restored=s1024")
    );
    assert_eq!(
        *seen.0.lock().unwrap_or_else(PoisonError::into_inner),
        [vec!["UC_PHOTO_STALE".to_owned()]]
    );
}

#[tokio::test]
async fn a_cancelled_service_stops_before_the_initial_sync() {
    let fx = fixture().await;
    let shutdown = CancellationToken::new();
    shutdown.cancel();
    let service = Service::new(stub(&[]), Repository::new(fx.pool.clone()), ());

    service.run(shutdown.clone()).await;

    assert_eq!(
        service.sync_with_retry(&shutdown).await,
        Attempts::Cancelled(0)
    );
    assert_eq!(service.photos.calls(), 0);
}

#[tokio::test]
async fn update_failures_are_counted_once_and_not_retried() {
    let targets = ["channel-1", "channel-2", "channel-1"].map(str::to_owned);
    let photos = HashMap::from([(
        "channel-1".to_owned(),
        "https://example.com/photo.jpg".to_owned(),
    )]);
    let calls = Mutex::new(Vec::new());
    let seen = &calls;

    let (updated, failed) = update_each(&targets, &photos, move |id, url| async move {
        seen.lock()
            .unwrap_or_else(PoisonError::into_inner)
            .push((id.to_owned(), url));
        Err("update failure")
    })
    .await;

    assert_eq!((updated, failed), (Vec::<String>::new(), 1));
    assert_eq!(
        calls.into_inner().unwrap_or_else(PoisonError::into_inner),
        [(
            "channel-1".to_owned(),
            "https://example.com/photo.jpg".to_owned()
        )]
    );
}

#[tokio::test]
async fn multiple_members_trigger_one_write_and_missing_rows_do_not_invalidate() {
    let targets = ["shared", "gone", "shared"].map(str::to_owned);
    let photos = HashMap::from([
        ("shared".into(), "one".into()),
        ("gone".into(), "two".into()),
    ]);
    let mut writes = Vec::new();
    let (updated, failed) = update_each(&targets, &photos, |id, _| {
        writes.push(id);
        std::future::ready(Ok::<_, &str>(if id == "gone" { 0 } else { 2 }))
    })
    .await;
    assert_eq!(writes, ["shared", "gone"]);
    assert_eq!(updated, ["shared"]);
    assert_eq!(failed, 0);
}

#[test]
fn known_photo_sizes_upgrade_once_to_the_standard_size() {
    for (url, want) in [
        (
            "https://example.com/avatar=s88=s240",
            "https://example.com/avatar=s1024=s240",
        ),
        (
            "https://example.com/avatar=s88-c-k",
            "https://example.com/avatar=s1024-c-k",
        ),
        (
            "https://example.com/a=s800-c",
            "https://example.com/a=s1024-c",
        ),
        ("https://example.com/a=s68", "https://example.com/a=s1024"),
        ("https://example.com/a=s176", "https://example.com/a=s1024"),
        (
            "https://example.com/a=s240=s88",
            "https://example.com/a=s240=s1024",
        ),
        ("https://example.com/a=s1024", "https://example.com/a=s1024"),
        (
            "https://example.com/plain.jpg",
            "https://example.com/plain.jpg",
        ),
    ] {
        assert_eq!(upgrade_resolution(url), want, "{url}");
    }
}
