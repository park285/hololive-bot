use std::time::Duration;

use hololive_dbtest::TestDatabase;
use hololive_shared::member::{Aliases, Member};
use hololive_shared::postgres::{Pool, Querier};
use time::macros::date;

use super::*;

const ROLE: &str = "hololive_runtime";

const SEED: &str = "INSERT INTO members(id,slug,channel_id,english_name,japanese_name,korean_name,short_korean_name,status,is_graduated,aliases,photo,org,suborg,sync_source,twitch_user_id,birthday,debut_date,official_link,units,chzzk_channel_id)
 VALUES(990001,'dir-test','UC_dir_test','Directory Test','ディレクトリ','디렉토리 테스트','디렉','graduated',true,
 '{\"ko\":[\"디렉짱\"],\"ja\":[\"でぃれ\"]}','https://example.invalid/photo.png','Holostars','JP','manual','twitch-dir',
 '2000-03-04','2021-05-06','https://example.invalid/dir','{ReGLOSS,Gamers}','chzzk-dir')";

async fn exec(pool: &Pool, sql: &str) {
    let lease = pool.acquire().await.expect("admin lease");
    lease.batch_execute(sql).await.expect("fixture sql");
}

#[tokio::test]
async fn roster_decodes_members_with_runtime_role() {
    let db = TestDatabase::new().await;
    exec(db.pool(), SEED).await;
    let directory = Directory::new(db.open_role_pool(ROLE).await);
    let roster = directory.roster().await.expect("roster");
    let member = roster.find("UC_dir_test").expect("seeded member");
    let expected = Member {
        id: 990_001,
        channel_id: "UC_dir_test".to_owned(),
        name: "Directory Test".to_owned(),
        name_ja: "ディレクトリ".to_owned(),
        name_ko: "디렉토리 테스트".to_owned(),
        short_korean_name: "디렉".to_owned(),
        aliases: Aliases {
            ko: vec!["디렉짱".to_owned()],
            ja: vec!["でぃれ".to_owned()],
        },
        is_graduated: true,
        photo: "https://example.invalid/photo.png".to_owned(),
        units: vec!["ReGLOSS".to_owned(), "Gamers".to_owned()],
        official_url: "https://example.invalid/dir".to_owned(),
        org: "Holostars".to_owned(),
        suborg: "JP".to_owned(),
        sync_source: "manual".to_owned(),
        chzzk_channel_id: "chzzk-dir".to_owned(),
        twitch_user_id: "twitch-dir".to_owned(),
        birthday: Some(date!(2000 - 03 - 04)),
        debut_date: Some(date!(2021 - 05 - 06)),
    };
    assert_eq!(member, &expected);
    assert_eq!(roster.resolve("でぃれ"), Some("UC_dir_test"));
    let names = roster.collab_names(
        &["ディレクトリ".to_owned(), "Unknown".to_owned()],
        "UC_host",
    );
    assert_eq!(format(&names), "디렉, Unknown");
}

#[tokio::test]
async fn roster_is_reused_within_ttl_and_reloaded_after() {
    let db = TestDatabase::new().await;
    let cached = Directory::new(db.open_role_pool(ROLE).await);
    let first = cached.roster().await.expect("first roster");
    exec(db.pool(), SEED).await;
    let second = cached.roster().await.expect("cached roster");
    assert!(Arc::ptr_eq(&first, &second));
    assert!(second.find("UC_dir_test").is_none());

    let expiring = Directory::with_ttl(db.open_role_pool(ROLE).await, Duration::ZERO);
    let before = expiring.roster().await.expect("roster");
    let after = expiring.roster().await.expect("reloaded roster");
    assert!(!Arc::ptr_eq(&before, &after));
    assert!(after.find("UC_dir_test").is_some());
}
