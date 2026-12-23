use std::sync::Arc;

use envutil::Env;
use hololive_api_shared::acl::Acl;
use hololive_api_shared::alarmhttp;
use hololive_api_shared::officialidentity::Directory;
use hololive_bot_durability::durability::{Store, fixture};
use hololive_db::postgres::{Pool, Querier};
use hololive_dbtest::TestDatabase;
use hololive_shared::health::Health;
use hololive_shared::secret::Secret;
use hololive_valkey::{Valkey, testvalkey};
use iris_client::TransportKind;
use iris_client::webhook::{MESSAGE_TYPE_TEXT, Message, MessageJson};
use tempfile::TempDir;

use super::dummy_runtime_config;
use crate::app::infra::Infrastructure;
use crate::app::planes::{admin_dependencies, bot_dependencies};
use crate::bot::runtime::{BotPlane, server};

const ROOM: &str = "1001";
const SEED_MEMBER: &str = "INSERT INTO members(id,slug,channel_id,english_name,japanese_name,korean_name,short_korean_name,status,is_graduated,aliases,photo,org,suborg,sync_source)
 VALUES(990002,'shared-dir','UC_shared_dir','Shared Directory','共有','공유 멤버','공유 멤버','active',false,'{\"ko\":[],\"ja\":[]}','','Hololive','JP','manual')";
const ADD_ALIAS: &str =
    "UPDATE members SET aliases = '{\"ko\":[\"공유별칭\"],\"ja\":[]}' WHERE id = 990002";

async fn execute(pool: &Pool, sql: &str) {
    let lease = pool.acquire().await.expect("admin lease");
    lease.batch_execute(sql).await.expect("fixture sql");
}

fn holodex() -> Arc<hololive_holodex::Provider> {
    let mut config = hololive_holodex::Config::default();
    config.distributed.enabled = false;
    let tls = hololive_shared::tls::platform_client_config().expect("tls");
    let client = hololive_holodex::Client::new(config, &Secret::new("holodex-key"), tls, None)
        .expect("holodex client");
    Arc::new(hololive_holodex::Provider::new(Arc::new(client), 2))
}

async fn infrastructure(
    db: &TestDatabase,
    kakao: &hololive_api_shared::acl::Settings,
) -> Infrastructure {
    let pool = db.open_role_pool("hololive_runtime").await;
    let valkey = Valkey::connect(&testvalkey::service(testvalkey::Service::Api, 5))
        .await
        .expect("valkey");
    Infrastructure {
        bot_pool: pool.clone(),
        admin_pool: pool.clone(),
        youtube_pool: pool.clone(),
        valkey: Arc::new(valkey),
        acl: Arc::new(Acl::load(pool.clone(), kakao).await.expect("acl")),
        directory: Arc::new(Directory::new(pool)),
        holodex: holodex(),
    }
}

async fn store_environment(db: &TestDatabase, dir: &TempDir) -> Env {
    let root = dir.path();
    let private = root.join("private");
    hololive_dbtest::messages::install(db.pool(), &private.join("templates.db"))
        .await
        .close()
        .await
        .expect("close template database");
    let text = |path: std::path::PathBuf| path.to_str().expect("utf-8 path").to_owned();
    Env::from_pairs([
        ("BOT_DURABLE_STORE_PATH", text(private.join("game.db"))),
        (
            "HOLOLIVE_TEMPLATE_SNAPSHOT_DIR",
            text(root.join("published")),
        ),
    ])
}

async fn bot_plane(
    db: &TestDatabase,
    dir: &TempDir,
    health: &Arc<Health>,
) -> (Infrastructure, BotPlane) {
    let alarm = alarmhttp::fixture::fixture(&[]);
    let mut config = dummy_runtime_config().bot;
    config.iris.transport = TransportKind::Http1;
    "http://127.0.0.1:9".clone_into(&mut config.iris.base_url);
    config.internal_h3.ca_cert_file = alarm
        .directory
        .path()
        .join("ca.crt")
        .to_string_lossy()
        .into_owned();
    let infra = infrastructure(db, &config.kakao).await;
    let env = store_environment(db, dir).await;
    let plane = Box::pin(BotPlane::build(
        &config,
        &env,
        bot_dependencies(&infra, health),
    ))
    .await
    .expect("bot plane");
    alarm.stop().await;
    (infra, plane)
}

fn info_command(message_id: &str) -> Message {
    Message {
        msg: "!정보 공유별칭".to_owned(),
        room: ROOM.to_owned(),
        sender: Some("Alice".to_owned()),
        json: MessageJson {
            user_id: "shared-directory-user".to_owned(),
            message_type: MESSAGE_TYPE_TEXT.to_owned(),
            message_id: message_id.to_owned(),
            ..MessageJson::default()
        },
    }
}

async fn replies(store: &Store) -> Vec<String> {
    fixture::read(store, |connection| {
        connection
            .prepare("SELECT payload FROM bot_reply_outbox ORDER BY id")?
            .query_map([], |row| row.get(0))?
            .collect()
    })
    .await
    .expect("stored replies")
}

#[tokio::test]
async fn the_bot_pages_and_admin_read_members_through_one_directory() {
    let db = TestDatabase::new().await;
    execute(db.pool(), SEED_MEMBER).await;
    let dir = tempfile::tempdir().expect("tempdir");
    let health = Arc::new(Health::new("test"));
    let (infra, plane) = bot_plane(&db, &dir, &health).await;

    let admin = admin_dependencies(&infra, &health, &plane);
    assert!(Arc::ptr_eq(&admin.directory, &infra.directory));
    let inputs = plane.server_inputs();
    assert!(Arc::ptr_eq(&inputs.directory, &infra.directory));
    let holders = Arc::strong_count(&infra.directory);
    let pages = server::stream_pages(&inputs);
    assert_eq!(
        Arc::strong_count(&infra.directory) - holders,
        2,
        "the page's member lookup and collab names both hold the shared directory"
    );
    drop(pages);

    let bot = plane.bot();
    Box::pin(bot.process_message(&info_command("shared-directory-1")))
        .await
        .expect("lookup before the alias exists");
    execute(db.pool(), ADD_ALIAS).await;
    admin.directory.invalidate().await;
    Box::pin(bot.process_message(&info_command("shared-directory-2")))
        .await
        .expect("lookup after the alias is added");
    let replies = replies(&inputs.durable).await;
    let [before, after] = replies.as_slice() else {
        panic!("{replies:?}");
    };
    assert!(!before.contains("공유 멤버"), "{before}");
    assert!(after.contains("공유 멤버"), "{after}");
    drop((bot, admin));
    plane.close().await.expect("close bot plane");
}
