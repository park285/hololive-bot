use super::*;
use hololive_store::messagestrings::MISC_VTUBER_FALLBACK;
use hololive_store::template::{Format, OutboxPost, Renderer, Request, TemplateKey};
use serde_json::Value;
use tempfile::TempDir;

fn arguments(args: &[&str]) -> Vec<String> {
    args.iter().map(|arg| (*arg).to_owned()).collect()
}

fn environment(dir: &TempDir) -> Env {
    let root = dir.path().to_str().unwrap();
    Env::from_pairs([
        ("BOT_DURABLE_STORE_PATH", format!("{root}/private/game.db")),
        (
            "HOLOLIVE_TEMPLATE_SNAPSHOT_DIR",
            format!("{root}/published"),
        ),
    ])
}

#[test]
fn private_data_and_publication_paths_are_disjoint() {
    for directory in [
        "relative",
        "/data",
        "/data/private",
        "/data/private/child",
        "/data/public/../private",
    ] {
        let env = Env::from_pairs([
            ("BOT_DURABLE_STORE_PATH", "/data/private/state.db"),
            ("HOLOLIVE_TEMPLATE_SNAPSHOT_DIR", directory),
        ]);
        assert!(Paths::load(&env).is_err(), "{directory}");
    }
}

#[test]
fn template_family_is_reserved_and_orphaned_files_are_not_opened() {
    for suffix in ["", "-wal", "-shm", "-journal", ".lock"] {
        let dir = TempDir::new().unwrap();
        let paths = Paths::load(&environment(&dir)).unwrap();
        let state = paths
            .database
            .with_file_name(format!("templates.db{suffix}"));
        let env = Env::from_pairs([
            ("BOT_DURABLE_STORE_PATH", state.to_str().unwrap()),
            (
                "HOLOLIVE_TEMPLATE_SNAPSHOT_DIR",
                paths.directory.to_str().unwrap(),
            ),
        ]);
        assert!(Paths::load(&env).is_err());
        std::fs::create_dir(state.parent().unwrap()).unwrap();
        std::fs::write(&state, b"existing state").unwrap();
        assert!(paths.require_unused_database().is_err());
        assert_eq!(std::fs::read(state).unwrap(), b"existing state");
        assert_eq!(paths.database.exists(), suffix.is_empty());
    }
}

#[tokio::test]
async fn member_profiles_render_the_edited_channel_without_affecting_others() {
    use hololive_bot_commands::formatter::Formatter;
    use hololive_store::member::Member;
    let dir = TempDir::new().unwrap();
    let env = environment(&dir);
    let paths = Paths::load(&env).unwrap();
    let seed = hololive_dbtest::messages::install(&paths.database).await;
    seed.close().await.unwrap();
    let input = dir.path().join("body");
    std::fs::write(&input, "채널 전용 프로필").unwrap();
    let mut edit = [
        "set",
        "1",
        "profile",
        "tester",
        "change",
        "CMD_HELP",
        "plain",
        input.to_str().unwrap(),
        "UC001",
    ];
    assert!(apply(&env, &edit).await.is_err());
    edit[5] = "CMD_PROFILE";
    edit[8] = " UC001 ";
    assert!(apply(&env, &edit).await.is_err());
    edit[8] = "UC001";
    assert_eq!(apply(&env, &edit).await.unwrap()["generation"], 2);
    assert_eq!(paths.check().await.unwrap(), 2);
    let store = paths.open().await.unwrap();
    let renderer = Renderer::new(store.snapshot());
    let strings = renderer.strings().unwrap();
    let formatter = Formatter::new("!", renderer, strings, false);
    let reply = formatter.reply(Format::Plain, time::OffsetDateTime::UNIX_EPOCH);
    for id in ["UC001", "UC002", ""] {
        let member = Member {
            channel_id: id.to_owned(),
            name: "멤버".into(),
            ..Member::default()
        };
        assert_eq!(
            reply.member_info(&member).await == "채널 전용 프로필",
            id == "UC001"
        );
    }
    store.close().await.unwrap();
}

fn invalid_document(original: &Value, kind: &str) -> Value {
    let mut document = original.clone();
    document["generation"] = if kind == "same-generation" {
        1.into()
    } else {
        99.into()
    };
    let entries = document["bundle"]["entries"].as_array_mut().unwrap();
    match kind {
            "room" => entries.push(serde_json::json!({
                "scope":{"room":"UC01"},"key":{"name":"OUTBOX_VIDEO","locale":"ko","variant":"plain"},"body":"잘못된 범위"
            })),
            "format" => entries.iter_mut().find(|e|e["key"]["name"]=="timefmt/stream_time_days").unwrap()["body"]="잘못된 %d".into(),
            "same-generation" => document["bundle"]["id"]="changed".into(),
            _ => document = Value::Null,
        }
    document
}

#[tokio::test]
async fn preflight_compares_the_live_database_and_reader_keeps_only_valid_publications() {
    let dir = TempDir::new().unwrap();
    let env = environment(&dir);
    let paths = Paths::load(&env).unwrap();
    let store = hololive_dbtest::messages::install(&paths.database).await;
    assert!(paths.check().await.is_err());
    store
        .attach_publisher(SnapshotPublisher::open(&paths.directory).await.unwrap())
        .await
        .unwrap();
    assert_eq!(paths.check().await.unwrap(), 1);
    let reader = Renderer::reader(&paths.directory).await.unwrap();
    let file = paths.directory.join("templates.snapshot.json");
    let original: Value = serde_json::from_slice(&std::fs::read(&file).unwrap()).unwrap();
    for kind in ["room", "format", "same-generation", "broken"] {
        let document = invalid_document(&original, kind);
        std::fs::write(&file, serde_json::to_vec(&document).unwrap()).unwrap();
        assert!(reader.refresh().await.is_err(), "{kind}");
        assert_eq!(reader.snapshot().generation, 1);
        assert!(paths.check().await.is_err(), "{kind}");
        if kind != "same-generation" {
            assert!(Renderer::reader(&paths.directory).await.is_err(), "{kind}");
        }
    }
    assert_eq!(reader.refresh_failures(), 4);
    std::fs::write(&file, serde_json::to_vec(&original).unwrap()).unwrap();
    let mut next = store.snapshot().bundle().clone();
    next.id = "repair".into();
    store
        .publish(operation("1", "repair", "tester", "recover").unwrap(), next)
        .await
        .unwrap();
    assert_eq!(reader.refresh().await.unwrap(), 2);
    assert_eq!(paths.check().await.unwrap(), 2);
    std::fs::write(&file, serde_json::to_vec(&original).unwrap()).unwrap();
    assert!(reader.refresh().await.is_err());
    assert_eq!(reader.snapshot().generation, 2);
    assert!(paths.check().await.is_err());
    store.close().await.unwrap();
}

#[tokio::test]
async fn unsupported_stored_scopes_fail_status_startup_and_rollback() {
    let dir = TempDir::new().unwrap();
    let env = environment(&dir);
    let paths = Paths::load(&env).unwrap();
    let store = hololive_dbtest::messages::install(&paths.database).await;
    let mut bundle = store.bundle_at(1).await.unwrap();
    bundle.id = "invalid-room".into();
    bundle.entries.push(Entry {
        key: Key::new("OUTBOX_VIDEO", "ko", "plain"),
        scope: Scope::Room("UC01".into()),
        body: "영상 {{ title|displayline }}".into(),
    });
    store
        .publish(
            operation("1", "invalid", "tester", "validate").unwrap(),
            bundle,
        )
        .await
        .unwrap();
    store.close().await.unwrap();
    assert!(apply(&env, &["status"]).await.is_err());
    assert!(paths.open().await.is_err());
    assert!(!paths.directory.join("templates.snapshot.json").exists());
    assert_eq!(
        apply(&env, &["operation", "invalid"]).await.unwrap()["generation"],
        2
    );
    let store = SqliteStore::open(&paths.database, template::contract().unwrap())
        .await
        .unwrap();
    store
        .rollback(operation("2", "repair", "tester", "undo").unwrap(), 1)
        .await
        .unwrap();
    store.close().await.unwrap();
    assert!(
        apply(&env, &["rollback", "3", "again", "tester", "undo", "2"])
            .await
            .is_err()
    );
    assert_eq!(
        apply(&env, &["status"]).await.unwrap()["stored_generation"],
        3
    );
    assert_eq!(paths.check().await.unwrap(), 3);
}

#[tokio::test]
async fn read_only_preflight_checks_the_future_owners_write_access() {
    use std::fs;
    use std::os::unix::fs::{PermissionsExt, symlink};
    let dir = TempDir::new().unwrap();
    let env = environment(&dir);
    let paths = Paths::load(&env).unwrap();
    let store = hololive_dbtest::messages::install(&paths.database).await;
    store
        .attach_publisher(SnapshotPublisher::open(&paths.directory).await.unwrap())
        .await
        .unwrap();
    let path = &paths.database;
    for (item, mode, restore) in [
        (path.with_added_extension("lock"), 0o400, 0o600),
        (path.clone(), 0o400, 0o600),
        (path.parent().unwrap().to_owned(), 0o500, 0o700),
        (paths.directory.clone(), 0o550, 0o750),
    ] {
        fs::set_permissions(&item, fs::Permissions::from_mode(mode)).unwrap();
        assert!(paths.check().await.is_err());
        fs::set_permissions(&item, fs::Permissions::from_mode(restore)).unwrap();
    }
    assert_eq!(paths.check().await.unwrap(), 1);
    store.close().await.unwrap();
    let wal = path.with_file_name("templates.db-wal");
    symlink(&wal, path.with_file_name("game.db")).unwrap();
    assert!(Paths::load(&env).is_err());
    assert!(!wal.exists());
}

#[tokio::test]
async fn preflight_rejects_drift_without_repairing_either_source() {
    use sqlitedb::rusqlite::Connection;
    use std::fs;
    use std::os::unix::fs::PermissionsExt;
    let dir = TempDir::new().unwrap();
    let env = environment(&dir);
    let paths = Paths::load(&env).unwrap();
    let store = hololive_dbtest::messages::install(&paths.database).await;
    store
        .attach_publisher(SnapshotPublisher::open(&paths.directory).await.unwrap())
        .await
        .unwrap();
    store.close().await.unwrap();
    assert_eq!(paths.check().await.unwrap(), 1);
    fs::set_permissions(&paths.directory, fs::Permissions::from_mode(0o770)).unwrap();
    assert!(paths.check().await.is_err());
    fs::set_permissions(&paths.directory, fs::Permissions::from_mode(0o750)).unwrap();
    let file = paths.directory.join("templates.snapshot.json");
    let original = fs::read(&file).unwrap();
    let mut changed: Value = serde_json::from_slice(&original).unwrap();
    changed["bundle"]["entries"]
        .as_array_mut()
        .unwrap()
        .swap(0, 1);
    fs::write(&file, serde_json::to_vec(&changed).unwrap()).unwrap();
    assert!(paths.check().await.is_err());
    fs::write(&file, &original).unwrap();
    let orphan = paths.database.with_file_name("templates.db-wal");
    fs::write(&orphan, b"orphan").unwrap();
    assert!(paths.check().await.is_err());
    assert_eq!(fs::read(&orphan).unwrap(), b"orphan");
    fs::remove_file(orphan).unwrap();
    assert_eq!(paths.check().await.unwrap(), 1);
    Connection::open(&paths.database)
        .unwrap()
        .execute(
            "UPDATE sqlitedb_migrations SET sha256=zeroblob(32) WHERE version=2",
            [],
        )
        .unwrap();
    let before = fs::read(&paths.database).unwrap();
    assert!(paths.check().await.is_err());
    assert_eq!(fs::read(&paths.database).unwrap(), before);
    assert_eq!(fs::read(file).unwrap(), original);
}

#[tokio::test]
async fn bad_arguments_do_not_open_an_owner_or_publish_a_file() {
    let dir = TempDir::new().unwrap();
    for args in [vec!["export", "extra"], vec!["set"], vec!["publish", "0"]] {
        assert!(run(&environment(&dir), &arguments(&args)).await.is_err());
    }
    assert_eq!(dir.path().read_dir().unwrap().count(), 0);
}

async fn apply(env: &Env, args: &[&str]) -> Result<Value, Failure> {
    let command = Command::parse(&arguments(args))?;
    let store = command.open(&Paths::load(env)?).await?;
    let result = command.apply(&store).await;
    store.close().await.unwrap();
    serde_json::from_str(&result?).context("decode result")
}

#[tokio::test]
async fn the_default_bundle_starts_an_installation() {
    let dir = TempDir::new().unwrap();
    let env = environment(&dir);
    assert_eq!(
        apply(&env, &["init"]).await.unwrap()["exported_generation"],
        1
    );
    assert!(apply(&env, &["init"]).await.is_err());
    let paths = Paths::load(&env).unwrap();
    assert_eq!(paths.check().await.unwrap(), 1);
    let reader = Renderer::reader(&paths.directory).await.unwrap();
    assert_eq!(*reader.snapshot().bundle(), template::defaults().unwrap());
}

#[tokio::test]
async fn an_initial_bundle_is_validated_and_cannot_overwrite_a_publication() {
    let mut bundle = template::defaults().unwrap();
    bundle.id = "first-install".into();
    let dir = TempDir::new().unwrap();
    let env = environment(&dir);
    let paths = Paths::load(&env).unwrap();
    let file = dir.path().join("bundle.json");
    let args = ["init", "--bundle", file.to_str().unwrap()];
    let mut invalid = bundle.clone();
    invalid.entries.retain(|e| e.key.name != "OUTBOX_VIDEO");
    std::fs::write(&file, serde_json::to_vec(&invalid).unwrap()).unwrap();
    assert!(apply(&env, &args).await.is_err());
    assert!(!paths.database.exists());
    bundle.entries.push(Entry {
        key: Key::new("CMD_HELP", "ko", "plain"),
        scope: Scope::Channel("UC01".into()),
        body: "override".into(),
    });
    std::fs::write(&file, serde_json::to_vec(&bundle).unwrap()).unwrap();
    assert!(apply(&env, &args).await.is_err());
    assert!(!paths.database.exists());
    bundle.entries.pop();
    std::fs::write(&file, serde_json::to_vec(&bundle).unwrap()).unwrap();
    assert_eq!(apply(&env, &args).await.unwrap()["exported_generation"], 1);
    assert!(apply(&env, &args).await.is_err());
    assert_eq!(paths.check().await.unwrap(), 1);
    let reader = Renderer::reader(&paths.directory).await.unwrap();
    assert_eq!(reader.snapshot().bundle().id, "first-install");
    assert!(
        apply(&env, &["operation", "bundle-initial"])
            .await
            .unwrap()
            .is_object()
    );
}

#[tokio::test]
async fn a_validated_channel_bundle_recovers_a_missing_worker_file_without_republishing() {
    let dir = TempDir::new().unwrap();
    let env = environment(&dir);
    let paths = Paths::load(&env).unwrap();
    let store = hololive_dbtest::messages::install(&paths.database).await;
    let mut bundle = store.bundle_at(1).await.unwrap();
    store.close().await.unwrap();
    bundle.id = "channel".into();
    bundle.entries.push(Entry {
        key: Key::new("OUTBOX_VIDEO", "ko", "plain"),
        scope: Scope::Room("UC01".into()),
        body: "새 영상 {{ title|displayline }}".into(),
    });
    let path = dir.path().join("edit.json");
    let publish = [
        "publish",
        "1",
        "custom",
        "tester",
        "edit",
        path.to_str().unwrap(),
    ];
    std::fs::write(&path, serde_json::to_vec(&bundle).unwrap()).unwrap();
    assert!(apply(&env, &publish).await.is_err());
    assert!(!paths.directory.exists());
    bundle.entries.last_mut().unwrap().scope = Scope::Channel("UC01".into());
    std::fs::write(&path, serde_json::to_vec_pretty(&bundle).unwrap()).unwrap();
    assert_eq!(
        apply(&env, &publish).await.unwrap()["exported_generation"],
        2
    );
    std::fs::remove_file(paths.directory.join("templates.snapshot.json")).unwrap();
    let exported = apply(&env, &["export"]).await.unwrap();
    assert_eq!(exported["stored_generation"], 2);
    assert_eq!(exported["exported_generation"], 2);
    let reader = Renderer::reader(&paths.directory).await.unwrap();
    let post = OutboxPost {
        title: "하나\n둘".into(),
        ..Default::default()
    };
    let request = Request::new(TemplateKey::OutboxVideo, "UC01", Format::Plain, &post).unwrap();
    assert_eq!(reader.render(request).await.unwrap(), "새 영상 하나 둘");
}

#[tokio::test]
async fn literal_changes_are_fenced_and_the_worker_can_read_without_the_owner() {
    let dir = TempDir::new().unwrap();
    let env = environment(&dir);
    let paths = Paths::load(&env).unwrap();
    let seed = hololive_dbtest::messages::install(&paths.database).await;
    let original = Renderer::new(seed.snapshot())
        .literal(MISC_VTUBER_FALLBACK)
        .unwrap();
    seed.close().await.unwrap();
    let body = dir.path().join("input");
    let file = body.to_str().unwrap();
    std::fs::write(&body, "이름 {literal}").unwrap();
    let set = [
        "set",
        "1",
        "change",
        "tester",
        "rename",
        "misc/vtuber_fallback",
        "plain",
        file,
    ];
    let status = apply(&env, &set).await.unwrap();
    assert_eq!(status["exported_generation"], 2);
    assert_eq!(apply(&env, &set).await.unwrap()["stored_generation"], 2);
    assert_eq!(
        apply(&env, &["operation", "change"]).await.unwrap()["generation"],
        2
    );
    let reader = Renderer::reader(&paths.directory).await.unwrap();
    assert_eq!(
        reader.literal(MISC_VTUBER_FALLBACK).unwrap(),
        "이름 {literal}"
    );
    reject_bad_format(&env, file).await;
    let undo = ["rollback", "2", "undo", "tester", "return", "1"];
    assert_eq!(apply(&env, &undo).await.unwrap()["exported_generation"], 3);
    let replay = apply(&env, &set).await.unwrap();
    assert_eq!(replay["generation"], 2);
    assert_eq!(replay["operation_id"], "change");
    assert_eq!(replay["stored_generation"], 3);
    assert_eq!(replay["exported_generation"], 3);
    let reader = Renderer::reader(&paths.directory).await.unwrap();
    assert_eq!(reader.literal(MISC_VTUBER_FALLBACK).unwrap(), original);
}

async fn reject_bad_format(env: &Env, file: &str) {
    let bad = [
        "set",
        "2",
        "bad",
        "tester",
        "bad args",
        "calendar/day",
        "plain",
        file,
    ];
    assert!(apply(env, &bad).await.is_err());
    assert_eq!(
        apply(env, &["status"]).await.unwrap()["stored_generation"],
        2
    );
}

#[test]
fn read_limited_rejects_oversized_inputs() {
    let dir = TempDir::new().unwrap();
    let path = dir.path().join("bundle.json");
    std::fs::write(&path, b"123456").unwrap();
    let file = path.to_str().unwrap();
    assert_eq!(read_limited(file, 6, "template bundle").unwrap(), b"123456");
    assert!(read_limited(file, 5, "template bundle").is_err());
}

#[tokio::test]
async fn live_preflight_reads_latest_generation_without_mutating_source_files() {
    let dir = TempDir::new().unwrap();
    let env = environment(&dir);
    let paths = Paths::load(&env).unwrap();
    let store = hololive_dbtest::messages::install(&paths.database).await;
    store
        .attach_publisher(SnapshotPublisher::open(&paths.directory).await.unwrap())
        .await
        .unwrap();
    let mut next = store.snapshot().bundle().clone();
    next.id = "live-wal".into();
    store
        .publish(
            operation("1", "live-wal", "tester", "verify live wal").unwrap(),
            next,
        )
        .await
        .unwrap();
    let private_dir = paths.database.parent().unwrap();
    let before_entries = {
        let mut names: Vec<_> = std::fs::read_dir(private_dir)
            .unwrap()
            .map(|entry| entry.unwrap().file_name())
            .collect();
        names.sort();
        names
    };
    let before_db = std::fs::read(&paths.database).unwrap();
    assert_eq!(paths.check().await.unwrap(), 2);
    let after_entries = {
        let mut names: Vec<_> = std::fs::read_dir(private_dir)
            .unwrap()
            .map(|entry| entry.unwrap().file_name())
            .collect();
        names.sort();
        names
    };
    assert_eq!(before_entries, after_entries);
    assert_eq!(std::fs::read(&paths.database).unwrap(), before_db);
    store.close().await.unwrap();
}
