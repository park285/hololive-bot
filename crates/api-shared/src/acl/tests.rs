use std::sync::Arc;
use std::time::Duration;

use envutil::Env;
use hololive_db::postgres::{Pool, Querier, Statement};
use hololive_dbtest::TestDatabase;

use super::{Acl, Error, Mode, Settings, State, is_chat_id};

const ROLE: &str = "hololive_runtime";

type StoredSettings = Vec<(String, Option<String>)>;

const SETTINGS: Statement = Statement::asset("SELECT key, value FROM acl_settings ORDER BY key");
const ROOMS: Statement =
    Statement::asset("SELECT room_id, list_type FROM acl_rooms ORDER BY room_id, list_type");
const PUT_SETTING: Statement =
    Statement::asset("INSERT INTO acl_settings (key, value) VALUES ($1, $2)");
const PUT_ROOM: Statement =
    Statement::asset("INSERT INTO acl_rooms (room_id, list_type) VALUES ($1, $2)");
const CHANGE_SETTING: Statement =
    Statement::asset("UPDATE acl_settings SET value = $2 WHERE key = $1");
const DROP_ROOM: Statement =
    Statement::asset("DELETE FROM acl_rooms WHERE room_id = $1 AND list_type = $2");
const BACKEND_PID: Statement = Statement::asset("SELECT pg_backend_pid()");
const BLOCKED_BY: Statement = Statement::asset(
    "SELECT count(*) FROM pg_stat_activity
    WHERE wait_event_type='Lock' AND $1::int=ANY(pg_blocking_pids(pid))",
);

fn defaults(enabled: bool, mode: Mode, rooms: &[&str]) -> Settings {
    Settings {
        rooms: rooms.iter().map(|room| (*room).to_owned()).collect(),
        enabled,
        mode,
    }
}

async fn settings(admin: &Pool) -> StoredSettings {
    let lease = admin.acquire().await.expect("lease");
    let rows = lease.query(&SETTINGS, &[]).await.expect("settings");
    rows.iter().map(|row| (row.get(0), row.get(1))).collect()
}

async fn wait_blocked_by(admin: &Pool, blocker: i32) {
    let lease = admin.acquire().await.expect("lease");
    let waiting = async {
        while lease
            .query_one(&BLOCKED_BY, &[&blocker])
            .await
            .expect("blocked")
            .get::<_, i64>(0)
            == 0
        {
            tokio::time::sleep(Duration::from_millis(5)).await;
        }
    };
    tokio::time::timeout(Duration::from_secs(30), waiting)
        .await
        .expect("no session waited on the uncommitted row");
}

async fn rooms(admin: &Pool) -> Vec<(String, String)> {
    let lease = admin.acquire().await.expect("lease");
    let rows = lease.query(&ROOMS, &[]).await.expect("rooms");
    rows.iter().map(|row| (row.get(0), row.get(1))).collect()
}

async fn seed(admin: &Pool, settings: &[(&str, &str)], rooms: &[(&str, &str)]) {
    let lease = admin.acquire().await.expect("lease");
    for (key, value) in settings {
        lease
            .execute(&PUT_SETTING, &[key, value])
            .await
            .expect("seed setting");
    }
    for (room, list) in rooms {
        lease
            .execute(&PUT_ROOM, &[room, list])
            .await
            .expect("seed room");
    }
}

fn pairs(items: &[(&str, &str)]) -> Vec<(String, String)> {
    items
        .iter()
        .map(|(a, b)| ((*a).to_owned(), (*b).to_owned()))
        .collect()
}

fn stored(items: &[(&str, &str)]) -> StoredSettings {
    items
        .iter()
        .map(|(a, b)| ((*a).to_owned(), Some((*b).to_owned())))
        .collect()
}

#[tokio::test]
async fn first_load_persists_the_defaults() {
    let db = TestDatabase::new().await;
    let acl = Acl::load(
        db.open_role_pool(ROLE).await,
        &defaults(true, Mode::Whitelist, &["1002", " 1001 ", "1001", ""]),
    )
    .await
    .expect("load");
    let status = acl.status();
    assert!(status.enabled);
    assert_eq!(status.mode, Mode::Whitelist);
    assert_eq!(status.rooms, ["1001", "1002"]);
    assert_eq!(
        settings(db.pool()).await,
        stored(&[("enabled", "true"), ("mode", "whitelist")])
    );
    assert_eq!(
        rooms(db.pool()).await,
        pairs(&[("1001", "whitelist"), ("1002", "whitelist")])
    );
}

#[tokio::test]
async fn first_load_in_blacklist_mode_files_defaults_under_the_blacklist() {
    let db = TestDatabase::new().await;
    let acl = Acl::load(
        db.open_role_pool(ROLE).await,
        &defaults(true, Mode::Blacklist, &["1003"]),
    )
    .await
    .expect("load");
    assert_eq!(acl.status().rooms, ["1003"]);
    assert!(!acl.is_room_allowed("1003"));
    assert!(acl.is_room_allowed("1004"));
    assert_eq!(rooms(db.pool()).await, pairs(&[("1003", "blacklist")]));
}

#[tokio::test]
async fn stored_state_wins_over_the_defaults() {
    let db = TestDatabase::new().await;
    seed(
        db.pool(),
        &[("enabled", "false"), ("mode", "blacklist")],
        &[("-9001", "blacklist")],
    )
    .await;
    let acl = Acl::load(
        db.open_role_pool(ROLE).await,
        &defaults(true, Mode::Whitelist, &["2004"]),
    )
    .await
    .expect("load");
    let status = acl.status();
    assert!(!status.enabled);
    assert_eq!(status.mode, Mode::Blacklist);
    assert_eq!(status.rooms, ["-9001"]);
    assert_eq!(rooms(db.pool()).await, pairs(&[("-9001", "blacklist")]));
}

#[tokio::test]
async fn invalid_stored_settings_fail_the_load() {
    let db = TestDatabase::new().await;
    seed(db.pool(), &[("enabled", "not-a-bool")], &[]).await;
    let error = Acl::load(
        db.open_role_pool(ROLE).await,
        &defaults(true, Mode::Whitelist, &["2004"]),
    )
    .await
    .expect_err("invalid enabled");
    assert!(matches!(error, Error::InvalidStoredEnabled(value) if value == "not-a-bool"));

    let db = TestDatabase::new().await;
    seed(
        db.pool(),
        &[("enabled", " TRUE "), ("mode", "greylist")],
        &[],
    )
    .await;
    let error = Acl::load(
        db.open_role_pool(ROLE).await,
        &defaults(true, Mode::Whitelist, &[]),
    )
    .await
    .expect_err("invalid mode");
    assert!(matches!(error, Error::InvalidStoredMode(value) if value == "greylist"));
}

#[tokio::test]
async fn invalid_default_rooms_fail_before_any_write() {
    let db = TestDatabase::new().await;
    let error = Acl::load(
        db.open_role_pool(ROLE).await,
        &defaults(
            true,
            Mode::Whitelist,
            &["홀로라이브 알림방", "18398338829933617"],
        ),
    )
    .await
    .expect_err("invalid default room");
    assert!(matches!(
        error,
        Error::InvalidDefaultRooms {
            invalid: 1,
            total: 2
        }
    ));
    assert_eq!(settings(db.pool()).await, stored(&[]));
    assert_eq!(rooms(db.pool()).await, pairs(&[]));
}

#[tokio::test]
async fn mutations_persist_and_follow_the_expected_mode() {
    let db = TestDatabase::new().await;
    let acl = Acl::load(
        db.open_role_pool(ROLE).await,
        &defaults(false, Mode::Whitelist, &[]),
    )
    .await
    .expect("load");
    assert!(acl.is_room_allowed("1099"));

    acl.set_enabled(true).await.expect("enable");
    assert!(!acl.is_room_allowed("1099"));
    assert!(acl.add_room(Mode::Whitelist, " 1099 ").await.expect("add"));
    assert!(!acl.add_room(Mode::Whitelist, "1099").await.expect("re-add"));
    assert!(acl.is_room_allowed("1099"));
    assert!(matches!(
        acl.add_room(Mode::Blacklist, "1100").await,
        Err(Error::ModeChanged)
    ));
    assert!(matches!(
        acl.add_room(Mode::Whitelist, "room-a").await,
        Err(Error::InvalidRoom)
    ));
    assert_eq!(
        settings(db.pool()).await,
        stored(&[("enabled", "true"), ("mode", "whitelist")])
    );
    assert_eq!(rooms(db.pool()).await, pairs(&[("1099", "whitelist")]));

    assert!(
        acl.remove_room(Mode::Whitelist, "1099")
            .await
            .expect("remove")
    );
    assert!(
        !acl.remove_room(Mode::Whitelist, "1099")
            .await
            .expect("re-remove")
    );
    assert_eq!(rooms(db.pool()).await, pairs(&[]));

    acl.set_mode(Mode::Blacklist).await.expect("mode");
    assert!(acl.is_room_allowed("1099"));
    assert_eq!(
        settings(db.pool()).await,
        stored(&[("enabled", "true"), ("mode", "blacklist")])
    );
}

#[tokio::test]
async fn rooms_written_by_another_instance_converge() {
    let db = TestDatabase::new().await;
    let acl = Acl::load(
        db.open_role_pool(ROLE).await,
        &defaults(true, Mode::Whitelist, &[]),
    )
    .await
    .expect("load");
    seed(
        db.pool(),
        &[],
        &[("1099", "whitelist"), ("3001", "whitelist")],
    )
    .await;

    assert!(!acl.add_room(Mode::Whitelist, "1099").await.expect("add"));
    assert_eq!(acl.status().rooms, ["1099"]);
    assert!(
        acl.remove_room(Mode::Whitelist, "3001")
            .await
            .expect("remove")
    );
    assert_eq!(rooms(db.pool()).await, pairs(&[("1099", "whitelist")]));
}

#[tokio::test]
async fn repeating_the_state_in_memory_repairs_diverged_rows() {
    let db = TestDatabase::new().await;
    let acl = Acl::load(
        db.open_role_pool(ROLE).await,
        &defaults(true, Mode::Whitelist, &["1099"]),
    )
    .await
    .expect("load");
    let lease = db.pool().acquire().await.expect("lease");
    for (key, value) in [("enabled", "false"), ("mode", "blacklist")] {
        let changed = lease
            .execute(&CHANGE_SETTING, &[&key, &value])
            .await
            .expect("diverge setting");
        assert_eq!(changed, 1, "{key}");
    }
    let dropped = lease
        .execute(&DROP_ROOM, &[&"1099", &"whitelist"])
        .await
        .expect("diverge room");
    assert_eq!(dropped, 1);
    drop(lease);

    acl.set_mode(Mode::Whitelist).await.expect("mode");
    acl.set_enabled(true).await.expect("enable");
    assert_eq!(
        settings(db.pool()).await,
        stored(&[("enabled", "true"), ("mode", "whitelist")])
    );
    assert!(acl.add_room(Mode::Whitelist, "1099").await.expect("add"));
    assert_eq!(rooms(db.pool()).await, pairs(&[("1099", "whitelist")]));
    assert!(acl.is_room_allowed("1099"));
}

#[tokio::test]
async fn an_unreachable_database_fails_repeated_changes_but_not_rejections() {
    let db = TestDatabase::new().await;
    let pool = db.open_role_pool(ROLE).await;
    let acl = Acl::load(pool.clone(), &defaults(true, Mode::Whitelist, &["1099"]))
        .await
        .expect("load");
    let before = acl.status();
    pool.close();

    assert!(matches!(acl.set_enabled(true).await, Err(Error::Db { .. })));
    assert!(matches!(
        acl.set_mode(Mode::Whitelist).await,
        Err(Error::Db { .. })
    ));
    assert!(matches!(
        acl.add_room(Mode::Whitelist, "1099").await,
        Err(Error::Db { .. })
    ));
    assert!(matches!(
        acl.add_room(Mode::Blacklist, "1099").await,
        Err(Error::ModeChanged)
    ));
    assert!(matches!(
        acl.add_room(Mode::Whitelist, "room-a").await,
        Err(Error::InvalidRoom)
    ));
    assert_eq!(acl.status(), before);
}

#[tokio::test]
async fn a_pending_add_is_invisible_and_later_mutations_wait_for_it() {
    let db = TestDatabase::new().await;
    let acl = Arc::new(
        Acl::load(
            db.open_role_pool(ROLE).await,
            &defaults(true, Mode::Whitelist, &[]),
        )
        .await
        .expect("load"),
    );
    let mut blocker = db.pool().acquire().await.expect("lease");
    let blocker_pid: i32 = blocker
        .query_one(&BACKEND_PID, &[])
        .await
        .expect("pid")
        .get(0);
    let tx = blocker.transaction().await.expect("begin");
    tx.execute(&PUT_ROOM, &[&"3001", &"whitelist"])
        .await
        .expect("uncommitted room");

    let add = tokio::spawn({
        let acl = Arc::clone(&acl);
        async move { acl.add_room(Mode::Whitelist, "3001").await }
    });
    wait_blocked_by(db.pool(), blocker_pid).await;
    let remove = tokio::spawn({
        let acl = Arc::clone(&acl);
        async move { acl.remove_room(Mode::Whitelist, "3001").await }
    });
    tokio::time::sleep(Duration::from_millis(200)).await;
    assert!(!acl.is_room_allowed("3001"));
    assert!(!add.is_finished());
    assert!(!remove.is_finished());

    tx.rollback().await.expect("rollback");
    assert!(add.await.expect("join").expect("add"));
    assert!(remove.await.expect("join").expect("remove"));
    assert!(!acl.is_room_allowed("3001"));
    assert_eq!(rooms(db.pool()).await, pairs(&[]));
}

#[tokio::test]
async fn an_interrupted_first_load_stores_nothing_and_the_next_load_initializes() {
    let db = TestDatabase::new().await;
    let defaults = defaults(true, Mode::Whitelist, &["1001"]);
    let mut blocker = db.pool().acquire().await.expect("lease");
    let blocker_pid: i32 = blocker
        .query_one(&BACKEND_PID, &[])
        .await
        .expect("pid")
        .get(0);
    let tx = blocker.transaction().await.expect("begin");
    tx.execute(&PUT_SETTING, &[&"mode", &"blacklist"])
        .await
        .expect("uncommitted mode");
    let load = tokio::spawn({
        let pool = db.open_role_pool(ROLE).await;
        let defaults = defaults.clone();
        async move { Acl::load(pool, &defaults).await.map(drop) }
    });
    wait_blocked_by(db.pool(), blocker_pid).await;
    tx.commit().await.expect("commit");
    assert!(load.await.expect("join").is_err());
    assert_eq!(
        settings(db.pool()).await,
        vec![("mode".to_owned(), Some("blacklist".to_owned()))]
    );
    Acl::load(db.open_role_pool(ROLE).await, &defaults)
        .await
        .expect("reload");
    assert_eq!(rooms(db.pool()).await, pairs(&[("1001", "blacklist")]));
}

fn state(enabled: bool, mode: Mode, whitelist: &[&str], blacklist: &[&str]) -> State {
    let set = |rooms: &[&str]| rooms.iter().map(|room| (*room).to_owned()).collect();
    State {
        enabled,
        mode,
        whitelist: set(whitelist),
        blacklist: set(blacklist),
    }
}

#[test]
fn rooms_are_allowed_by_the_active_list_only() {
    let disabled = state(false, Mode::Whitelist, &["1"], &[]);
    assert!(disabled.allows("") && disabled.allows("2") && disabled.allows("1"));

    let whitelist = state(true, Mode::Whitelist, &["1"], &["2"]);
    assert!(whitelist.allows("1"));
    assert!(!whitelist.allows("2"));
    assert!(!whitelist.allows(""));

    let blacklist = state(true, Mode::Blacklist, &["1"], &["2"]);
    assert!(!blacklist.allows("2"));
    assert!(blacklist.allows("1"));
    assert!(blacklist.allows(""));
}

#[test]
fn chat_ids_must_be_canonical_signed_64_bit_integers() {
    for room in ["18398338829933617", "-4567", "0", "9223372036854775807"] {
        assert!(is_chat_id(room), "{room}");
    }
    for room in [
        "홀로라이브 알림방",
        "room-a",
        "+123",
        "0123",
        "-0",
        "12 3",
        " 42 ",
        "9223372036854775808",
    ] {
        assert!(!is_chat_id(room), "{room}");
    }
}

#[test]
fn modes_parse_case_and_space_insensitively() {
    assert_eq!(" Whitelist ".parse(), Ok(Mode::Whitelist));
    assert_eq!("BLACKLIST".parse(), Ok(Mode::Blacklist));
    assert!("".parse::<Mode>().is_err());
    assert!("unknown".parse::<Mode>().is_err());
}

fn env(vars: &[(&str, &str)]) -> Env {
    Env::from_pairs(vars.iter().copied())
}

#[test]
fn settings_keep_the_go_env_names_defaults_and_validation() {
    let loaded = Settings::from_env(&env(&[("KAKAO_ROOMS", " 1, ,2 ")])).expect("defaults");
    assert_eq!(loaded, defaults(true, Mode::Whitelist, &["1", "2"]));

    let loaded = Settings::from_env(&env(&[
        ("KAKAO_ROOMS", "1"),
        ("KAKAO_ACL_ENABLED", "false"),
        ("KAKAO_ACL_MODE", " BlackList "),
    ]))
    .expect("explicit");
    assert_eq!(loaded, defaults(false, Mode::Blacklist, &["1"]));

    for (vars, message) in [
        (
            vec![("KAKAO_ROOMS", "1"), ("KAKAO_ACL_ENABLED", " ")],
            "KAKAO_ACL_ENABLED must not be empty",
        ),
        (
            vec![("KAKAO_ROOMS", "1"), ("KAKAO_ACL_MODE", "grey")],
            "invalid KAKAO_ACL_MODE: \"grey\"",
        ),
        (vec![("KAKAO_ROOMS", " , ")], "KAKAO_ROOMS is required"),
    ] {
        let error = Settings::from_env(&env(&vars)).expect_err(message);
        assert_eq!(error.to_string(), message);
    }
    assert!(
        Settings::from_env(&env(&[
            ("KAKAO_ROOMS", "1"),
            ("KAKAO_ACL_ENABLED", "maybe")
        ]))
        .is_err()
    );
}
