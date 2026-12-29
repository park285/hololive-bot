use std::collections::HashMap;
use std::fs;
use std::sync::{Arc, Mutex};

use bytes::Bytes;
use envutil::Env;
use hololive_api_shared::acl::Acl;
use hololive_api_shared::alarmhttp::InternalH3Options;
use hololive_api_shared::gemini::fixture::{Reply, serve};
use hololive_api_shared::officialidentity::Directory;
use hololive_api_shared::scheduleposter::ChangeTarget;
use hololive_http::exposition::Sources;
use hololive_http::httpserver;
use hololive_shared::health::Health;
use hololive_shared::secret::Secret;
use hololive_shared::settings::{NotificationSettings, PostgresSettings, ServerSettings};
use hololive_valkey::Valkey;
use http_body_util::Full;
use rcgen::{BasicConstraints, CertificateParams, IsCa, KeyPair, KeyUsagePurpose};
use serde_json::Value;
use tokio::sync::{Notify, watch};

use crate::config::{AdminPlaneConfig, IngestionConfig};
use crate::photosync::{Photos, PhotosUpdated, Service};

use super::foundation::{build_settings, load_x_spaces};
use super::posters::{build_schedule_poster_service, map_change_target, vertex_http_client};
use super::server::build_router;
use super::tasks::AdminPhotosUpdated;
use super::{AdminPlane, CardDataChange, Dependencies};

fn sample_admin_config(dir: &tempfile::TempDir) -> AdminPlaneConfig {
    let env = Env::from_pairs([
        ("SERVER_PORT", "30006"),
        ("HOLOLIVE_H3_ADDR", ":30006"),
        ("HOLOLIVE_H3_CERT_FILE", "/tmp/cert.pem"),
        ("HOLOLIVE_H3_KEY_FILE", "/tmp/key.pem"),
    ]);
    AdminPlaneConfig {
        environment: "development".to_owned(),
        server: ServerSettings::from_env(&env, Secret::new("secret-key")).expect("server settings"),
        internal_h3: InternalH3Options::default(),
        postgres: PostgresSettings::endpoint_from_env(&env).expect("postgres endpoint"),
        notification: NotificationSettings::from_env(&env).expect("notification settings"),
        ingestion: IngestionConfig {
            photo_sync_enabled: true,
        },
        settings_file_path: dir.path().join("settings.json"),
        alarm_service_url: "https://127.0.0.1:30007".to_owned(),
        x_spaces_key_file: String::new(),
        schedule_poster_config_file: String::new(),
        schedule_poster_gemini_key_file: String::new(),
    }
}

#[test]
fn build_settings_rejects_malformed_json_file() {
    let dir = tempfile::tempdir().expect("tempdir");
    let cfg = sample_admin_config(&dir);
    fs::write(&cfg.settings_file_path, "{bad-json").expect("write malformed settings");
    assert!(build_settings(&cfg).is_err());
}

#[test]
fn map_change_target_preserves_variants() {
    assert_eq!(map_change_target(ChangeTarget::All), CardDataChange::All);
    assert_eq!(
        map_change_target(ChangeTarget::Channel("UC1".to_owned())),
        CardDataChange::Schedule("UC1".to_owned())
    );
}

#[tokio::test]
async fn x_spaces_empty_and_schedule_poster_disabled_short_circuit_without_adc() {
    let dir = tempfile::tempdir().expect("tempdir");
    let mut cfg = sample_admin_config(&dir);
    cfg.schedule_poster_config_file.clear();

    let db = hololive_dbtest::TestDatabase::new().await;
    let pool = db.open_role_pool("hololive_runtime").await;
    assert!(
        load_x_spaces(pool.clone(), "  ")
            .expect("disabled xspaces")
            .is_none()
    );

    let store = hololive_api_shared::scheduleposter::Store::new(pool);
    let (_tx, rx) = watch::channel(None);
    let empty_env = Env::default();
    let service = build_schedule_poster_service(&cfg, &empty_env, store, rx)
        .expect("disabled poster ignores missing GOOGLE_APPLICATION_CREDENTIALS");
    assert!(service.is_none());
}

#[tokio::test]
async fn the_poster_model_client_does_not_resend_a_prompt_to_a_redirect_target() {
    let target = serve(vec![Reply::json(200, "{}")]).await;
    let origin = serve(vec![Reply {
        headers: vec![("location", target.url.clone())],
        ..Reply::json(307, "")
    }])
    .await;
    let response = vertex_http_client()
        .expect("client")
        .post(&origin.url)
        .body("prompt")
        .send()
        .await
        .expect("response");
    assert_eq!(response.status().as_u16(), 307);
    assert!(target.seen().is_empty());
}

async fn admin_dependencies() -> (hololive_dbtest::TestDatabase, Dependencies) {
    let db = hololive_dbtest::TestDatabase::new().await;
    let pool = db.open_role_pool("hololive_runtime").await;
    let valkey = Valkey::connect(&hololive_valkey::testvalkey::service(
        hololive_valkey::testvalkey::Service::Api,
        11,
    ))
    .await
    .expect("valkey");
    let acl = Arc::new(
        Acl::load(
            pool.clone(),
            &hololive_api_shared::acl::Settings::from_env(&Env::from_pairs([(
                "KAKAO_ROOMS",
                "1001",
            )]))
            .expect("acl settings"),
        )
        .await
        .expect("acl"),
    );
    let tls = hololive_shared::tls::platform_client_config().expect("tls");
    let mut holodex_cfg = hololive_holodex::Config::default();
    holodex_cfg.distributed.enabled = false;
    let client = Arc::new(
        hololive_holodex::Client::new(holodex_cfg, &Secret::new("holodex-key"), tls, None)
            .expect("holodex client"),
    );
    let deps = Dependencies {
        directory: Arc::new(Directory::new(pool.clone())),
        pool,
        valkey,
        acl,
        holodex: Arc::new(hololive_holodex::Provider::new(client, 2)),
        iris_rooms: None,
        health: Arc::new(Health::new("test")),
        on_card_data_changed: None,
    };
    (db, deps)
}

fn internal_ca_file(dir: &tempfile::TempDir) -> String {
    let key = KeyPair::generate().expect("ca key");
    let mut params = CertificateParams::new(Vec::<String>::new()).expect("ca params");
    params.is_ca = IsCa::Ca(BasicConstraints::Unconstrained);
    params.key_usages = vec![KeyUsagePurpose::KeyCertSign];
    let path = dir.path().join("internal-ca.crt");
    fs::write(&path, params.self_signed(&key).expect("ca").pem()).expect("write ca");
    path.to_string_lossy().into_owned()
}

#[tokio::test]
async fn admin_plane_requires_non_blank_api_secret_key() {
    let dir = tempfile::tempdir().expect("tempdir");
    let mut cfg = sample_admin_config(&dir);
    cfg.server.api_key = Secret::new("  ");
    let (_db, deps) = admin_dependencies().await;
    let res = AdminPlane::build(&cfg, &Env::default(), deps).await;
    let Err(err) = res else {
        panic!("blank API_SECRET_KEY must be rejected");
    };
    assert!(err.to_string().contains("API_SECRET_KEY"));
}

#[tokio::test]
async fn admin_plane_metrics_join_the_process_exposition() {
    let dir = tempfile::tempdir().expect("tempdir");
    let mut cfg = sample_admin_config(&dir);
    cfg.internal_h3.ca_cert_file = internal_ca_file(&dir);
    "alarm.internal".clone_into(&mut cfg.internal_h3.server_name);
    let (_db, deps) = admin_dependencies().await;
    let plane = AdminPlane::build(&cfg, &Env::default(), deps)
        .await
        .expect("admin plane");
    let sources = Sources {
        extra: vec![plane.metrics_gatherer()],
        ..Sources::default()
    };
    let rendered = String::from_utf8(sources.collect().await.render()).expect("utf-8");
    assert!(
        rendered.contains("hololive_admin_rate_limit_check_failures_total 0\n"),
        "{rendered}"
    );
}

async fn post(router: &httpserver::Router, path: &str, body: &'static str) -> (u16, Value) {
    let request = http::Request::builder()
        .method(http::Method::POST)
        .uri(path)
        .header("x-api-key", "secret-key")
        .header("content-type", "application/json")
        .body(Full::new(Bytes::from_static(body.as_bytes())))
        .expect("request");
    let peer = "192.0.2.1:1234".parse().expect("peer");
    let (parts, body) = router.respond(request, Some(peer)).await.into_parts();
    (
        parts.status.as_u16(),
        serde_json::from_slice(&body).expect("json body"),
    )
}

#[tokio::test]
async fn an_alias_added_by_admin_is_visible_at_once_through_the_shared_directory() {
    let dir = tempfile::tempdir().expect("tempdir");
    let mut cfg = sample_admin_config(&dir);
    cfg.internal_h3.ca_cert_file = internal_ca_file(&dir);
    "alarm.internal".clone_into(&mut cfg.internal_h3.server_name);
    let (_db, deps) = admin_dependencies().await;
    let shared = Arc::clone(&deps.directory);
    let plane = AdminPlane::build(&cfg, &Env::default(), deps)
        .await
        .expect("admin plane");
    let metrics = Sources::default().metrics();
    let router = build_router(&plane.config, &plane.deps, plane.mounted, metrics);

    let (status, created) = post(
        &router,
        "/api/holo/members",
        r#"{"name":"Shared Directory","channelId":"UCshareddirectory000000a"}"#,
    )
    .await;
    assert_eq!(status, 201, "{created}");
    let primed = shared.roster().await.expect("primed roster");
    assert_eq!(primed.resolve("공유별칭"), None);

    let (status, added) = post(
        &router,
        &format!("/api/holo/members/{}/aliases", created["memberId"]),
        r#"{"type":"ko","alias":"공유별칭"}"#,
    )
    .await;
    assert_eq!(status, 200, "{added}");
    let updated = shared.roster().await.expect("updated roster");
    assert_eq!(
        updated.resolve("공유별칭"),
        Some("UCshareddirectory000000a")
    );
}

#[tokio::test]
async fn photo_sync_arc_photos_and_dual_hook() {
    struct StubPhotos;
    impl Photos for StubPhotos {
        fn channel_photos(
            &self,
        ) -> impl Future<Output = Result<HashMap<String, String>, hololive_holodex::Error>> + Send
        {
            std::future::ready(Ok(HashMap::new()))
        }
    }
    let arc_provider = Arc::new(StubPhotos);
    assert!(
        arc_provider
            .channel_photos()
            .await
            .expect("arc photos")
            .is_empty()
    );

    let db = hololive_dbtest::TestDatabase::new().await;
    let pool = db.open_role_pool("hololive_runtime").await;
    let recorded = Arc::new(Mutex::new(Vec::new()));
    let recorded_cb = Arc::clone(&recorded);
    let hook = AdminPhotosUpdated {
        directory: Arc::new(Directory::new(pool.clone())),
        roster_notify: Arc::new(Notify::new()),
        on_card_data_changed: Some(Arc::new(move |change| {
            recorded_cb.lock().expect("lock").push(change);
        })),
    };
    hook.photos_updated(&["UC123".to_owned()]).await;
    let _svc = Service::new(arc_provider, crate::photosync::Repository::new(pool), hook);
    assert_eq!(
        *recorded.lock().expect("lock"),
        vec![CardDataChange::ProfileChannels(vec!["UC123".to_owned()])]
    );
}
