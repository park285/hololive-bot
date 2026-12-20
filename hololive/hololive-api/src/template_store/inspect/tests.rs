use super::*;
use std::fs::{self, Permissions};
use std::os::unix::fs::PermissionsExt;
use tempfile::TempDir;

#[test]
fn open_live_copy_reads_uncheckpointed_wal_from_read_only_directory() {
    let dir = TempDir::new().unwrap();
    let db_path = dir.path().join("templates.db");
    let writer = Connection::open(&db_path).unwrap();
    writer
        .execute_batch(
            "PRAGMA journal_mode = WAL; PRAGMA wal_autocheckpoint = 0; CREATE TABLE t(v INTEGER); INSERT INTO t VALUES (1);",
        )
        .unwrap();
    writer
        .execute_batch("PRAGMA wal_checkpoint(TRUNCATE);")
        .unwrap();
    writer.execute("INSERT INTO t VALUES (2)", []).unwrap();
    let wal_path = companion_path(&db_path, "-wal");
    assert!(wal_path.metadata().unwrap().len() > 0);
    let owner_uid = dir.path().symlink_metadata().unwrap().uid();
    fs::set_permissions(dir.path(), Permissions::from_mode(0o500)).unwrap();
    let result = open_live_copy(&db_path, owner_uid).map(|(scratch, conn)| {
        let count: i64 = conn
            .query_row("SELECT COUNT(*) FROM t", [], |row| row.get(0))
            .unwrap();
        drop(conn);
        drop(scratch);
        count
    });
    fs::set_permissions(dir.path(), Permissions::from_mode(0o700)).unwrap();
    assert_eq!(result.unwrap(), 2);
    drop(writer);
}
