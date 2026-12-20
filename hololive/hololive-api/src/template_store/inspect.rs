use std::fmt::Write;
use std::fs::{DirBuilder, File, Metadata, OpenOptions, TryLockError};
use std::io;
use std::os::unix::fs::{DirBuilderExt, MetadataExt, OpenOptionsExt};
use std::path::{Path, PathBuf};
use std::time::Duration;

use sqlitedb::rusqlite::{Connection, OpenFlags};
use templates::{Bundle, Entry, Key, Scope};
use templates_sqlite::Error;

const ACTIVE: &str = include_str!("active.sql");
const LIVE_COPY_ATTEMPTS: usize = 3;
const LIVE_COPY_BACKOFF: Duration = Duration::from_millis(25);

#[derive(Clone, Copy, PartialEq, Eq)]
struct FileStamp {
    dev: u64,
    ino: u64,
    len: u64,
    ctime: (i64, i64),
    mtime: (i64, i64),
}

impl FileStamp {
    fn from_metadata(info: &Metadata) -> Self {
        Self {
            dev: info.dev(),
            ino: info.ino(),
            len: info.len(),
            ctime: (info.ctime(), info.ctime_nsec()),
            mtime: (info.mtime(), info.mtime_nsec()),
        }
    }
}

struct ScratchDir(PathBuf);

impl ScratchDir {
    fn new() -> Result<Self, Error> {
        let base = std::env::temp_dir();
        for _ in 0..8 {
            let mut bytes = [0u8; 16];
            aws_lc_rs::rand::fill(&mut bytes).map_err(|_| Error::SnapshotFile)?;
            let mut name = String::from("hololive-templates-inspect-");
            for byte in bytes {
                let _ = write!(name, "{byte:02x}");
            }
            let dir = base.join(name);
            match DirBuilder::new().mode(0o700).create(&dir) {
                Ok(()) => return Ok(Self(dir)),
                Err(error) if error.kind() == io::ErrorKind::AlreadyExists => {}
                Err(error) => return Err(error.into()),
            }
        }
        Err(Error::SnapshotFile)
    }
}

impl Drop for ScratchDir {
    fn drop(&mut self) {
        let _ = std::fs::remove_dir_all(&self.0);
    }
}

fn is_regular_owned(info: &Metadata, owner_uid: u32) -> bool {
    info.is_file() && info.uid() == owner_uid && info.nlink() == 1
}

fn companion_path(path: &Path, suffix: &str) -> PathBuf {
    let mut other = path.as_os_str().to_owned();
    other.push(suffix);
    PathBuf::from(other)
}

fn check_companions(path: &Path, owner_uid: u32, live: bool) -> Result<(), Error> {
    for suffix in ["-wal", "-shm", "-journal"] {
        let allowed = live && suffix != "-journal";
        match std::fs::symlink_metadata(companion_path(path, suffix)) {
            Ok(info) if allowed && is_regular_owned(&info, owner_uid) => {}
            Ok(_) => return Err(Error::SnapshotFile),
            Err(error) if error.kind() == io::ErrorKind::NotFound => {}
            Err(error) => return Err(error.into()),
        }
    }
    Ok(())
}

fn stat_regular(path: &Path, owner_uid: u32) -> Result<FileStamp, Error> {
    let info = std::fs::symlink_metadata(path)?;
    if !is_regular_owned(&info, owner_uid) {
        return Err(Error::SnapshotFile);
    }
    Ok(FileStamp::from_metadata(&info))
}

fn stat_optional_regular(path: &Path, owner_uid: u32) -> Result<Option<FileStamp>, Error> {
    match std::fs::symlink_metadata(path) {
        Ok(info) if is_regular_owned(&info, owner_uid) => Ok(Some(FileStamp::from_metadata(&info))),
        Ok(_) => Err(Error::SnapshotFile),
        Err(error) if error.kind() == io::ErrorKind::NotFound => Ok(None),
        Err(error) => Err(error.into()),
    }
}

fn copy_regular_file(src: &Path, dst: &Path, owner_uid: u32) -> Result<FileStamp, Error> {
    let before = stat_regular(src, owner_uid)?;
    let mut input = File::open(src)?;
    let opened = input.metadata()?;
    if !is_regular_owned(&opened, owner_uid)
        || opened.dev() != before.dev
        || opened.ino() != before.ino
    {
        return Err(Error::SnapshotFile);
    }
    let mut output = OpenOptions::new()
        .create_new(true)
        .write(true)
        .mode(0o600)
        .open(dst)?;
    io::copy(&mut input, &mut output)?;
    Ok(before)
}

fn copy_live_snapshot(path: &Path, owner_uid: u32) -> Result<(ScratchDir, PathBuf), Error> {
    let scratch = ScratchDir::new()?;
    let dst_db = scratch.0.join("templates.db");
    let dst_wal = scratch.0.join("templates.db-wal");
    let wal_path = companion_path(path, "-wal");
    for attempt in 0..LIVE_COPY_ATTEMPTS {
        let _ = std::fs::remove_file(&dst_db);
        let _ = std::fs::remove_file(&dst_wal);
        check_companions(path, owner_uid, true)?;
        let db_before = copy_regular_file(path, &dst_db, owner_uid)?;
        let wal_before = match stat_optional_regular(&wal_path, owner_uid)? {
            Some(_) => Some(copy_regular_file(&wal_path, &dst_wal, owner_uid)?),
            None => None,
        };
        let db_after = stat_regular(path, owner_uid)?;
        let wal_after = stat_optional_regular(&wal_path, owner_uid)?;
        if db_before == db_after && wal_before == wal_after {
            return Ok((scratch, dst_db));
        }
        if attempt + 1 < LIVE_COPY_ATTEMPTS {
            std::thread::sleep(LIVE_COPY_BACKOFF);
        }
    }
    Err(Error::SnapshotFile)
}

fn open_live_copy(path: &Path, owner_uid: u32) -> Result<(ScratchDir, Connection), Error> {
    let flags = OpenFlags::SQLITE_OPEN_READ_WRITE | OpenFlags::SQLITE_OPEN_NO_MUTEX;
    for attempt in 0..LIVE_COPY_ATTEMPTS {
        let (scratch, copy_path) = copy_live_snapshot(path, owner_uid)?;
        let db = Connection::open_with_flags(&copy_path, flags)?;
        db.busy_timeout(Duration::from_secs(5))?;
        db.execute_batch("PRAGMA temp_store = memory; PRAGMA foreign_keys = 1;")?;
        let status = db.query_row("PRAGMA quick_check(1)", [], |row| row.get::<_, String>(0))?;
        if status == "ok" {
            db.execute_batch("PRAGMA query_only = 1;")?;
            return Ok((scratch, db));
        }
        drop(db);
        drop(scratch);
        if attempt + 1 < LIVE_COPY_ATTEMPTS {
            std::thread::sleep(LIVE_COPY_BACKOFF);
        }
    }
    Err(Error::InvalidSnapshot)
}

fn open_immutable(path: &Path, owner_uid: u32) -> Result<Connection, Error> {
    check_companions(path, owner_uid, false)?;
    let flags = OpenFlags::SQLITE_OPEN_READ_ONLY
        | OpenFlags::SQLITE_OPEN_NO_MUTEX
        | OpenFlags::SQLITE_OPEN_URI;
    let mut uri = String::from("file:");
    for &byte in path.as_os_str().as_encoded_bytes() {
        if byte == b'/' {
            uri.push('/');
        } else {
            write!(uri, "%{byte:02X}").expect("write to a string");
        }
    }
    uri.push_str("?mode=ro&immutable=1");
    let db = Connection::open_with_flags(uri, flags)?;
    db.busy_timeout(Duration::from_secs(5))?;
    db.execute_batch(
        "PRAGMA query_only = 1; PRAGMA temp_store = memory; PRAGMA foreign_keys = 1;",
    )?;
    Ok(db)
}

pub(super) fn active(path: &Path) -> Result<(i64, Bundle), Error> {
    let path = sqlitedb::DbPath::try_from(path)?;
    let path = path.as_path();
    let parent = path.parent().ok_or(Error::NotFound)?.symlink_metadata()?;
    if !parent.is_dir() || parent.mode() & 0o777 != 0o700 {
        return Err(Error::SnapshotFile);
    }
    let owner_uid = parent.uid();
    let lock_path = path.with_added_extension("lock");
    for item in [path, &lock_path] {
        let info = item.symlink_metadata()?;
        if !is_regular_owned(&info, owner_uid) || info.mode() & 0o600 != 0o600 {
            return Err(Error::SnapshotFile);
        }
    }
    let lock = File::open(lock_path)?;
    let live = match lock.try_lock_shared() {
        Ok(()) => false,
        Err(TryLockError::WouldBlock) => true,
        Err(TryLockError::Error(error)) => return Err(error.into()),
    };
    if live {
        let (scratch, db) = open_live_copy(path, owner_uid)?;
        let result = load(&db);
        drop(db);
        drop(scratch);
        result
    } else {
        let db = open_immutable(path, owner_uid)?;
        load(&db)
    }
}

fn load(db: &Connection) -> Result<(i64, Bundle), Error> {
    let mut statement = db.prepare(ACTIVE)?;
    let mut rows = statement.query([])?;
    let mut row = rows.next()?.ok_or(Error::NotFound)?;
    let generation = row.get::<_, i64>(0)?;
    if generation <= 0 {
        return Err(Error::InvalidSnapshot);
    }
    let mut bundle = Bundle {
        id: row.get(1)?,
        contract_id: row.get(2)?,
        defaults_ref: row.get(3)?,
        entries: Vec::new(),
    };
    loop {
        let scope = match row
            .get_ref(7)?
            .as_str()
            .map_err(|_| Error::InvalidSnapshot)?
        {
            "base" => Scope::Base,
            "global" => Scope::Global,
            "room" => Scope::Room(row.get(8)?),
            "channel" => Scope::Channel(row.get(8)?),
            _ => return Err(Error::InvalidSnapshot),
        };
        bundle.entries.push(Entry {
            key: Key {
                name: row.get(4)?,
                locale: row.get(5)?,
                variant: row.get(6)?,
            },
            scope,
            body: row.get(9)?,
        });
        let Some(next) = rows.next()? else { break };
        row = next;
    }
    Ok((generation, bundle))
}

#[cfg(test)]
mod tests;
