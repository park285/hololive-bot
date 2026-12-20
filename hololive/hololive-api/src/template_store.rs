mod inspect;

use std::io::Read;
use std::os::unix::fs::MetadataExt;
use std::path::{Path, PathBuf};

use envutil::Env;
use hololive_bot_durability::durability::store_path;
use hololive_shared::failure::{Context, Failure};
use hololive_store::template::{self, Renderer, SNAPSHOT_DIR_ENV, snapshot_directory};
use templates_sqlite::SqliteStore;

#[derive(serde::Deserialize)]
#[serde(deny_unknown_fields)]
struct Document {
    version: u8,
    generation: i64,
    bundle: templates::Bundle,
}

#[derive(Clone)]
pub struct Paths {
    pub(super) database: PathBuf,
    pub(super) directory: PathBuf,
}

fn check_files(path: &Path) -> Result<(), Failure> {
    for suffix in ["", "-wal", "-shm", "-journal", ".lock"] {
        let mut file = path.as_os_str().to_owned();
        file.push(suffix);
        match std::fs::symlink_metadata(file) {
            Ok(info) if info.is_file() && info.nlink() == 1 => {}
            Err(error) if error.kind() == std::io::ErrorKind::NotFound => {}
            Ok(_) => return Err(Failure::new("invalid or aliased SQLite file")),
            Err(error) => return Err(Failure::wrap("inspect database path", error)),
        }
    }
    Ok(())
}

impl Paths {
    pub(super) fn load(env: &Env) -> Result<Self, Failure> {
        let state = store_path(env).context("load bot durable store path")?;
        let database = state.with_file_name("templates.db");
        let directory = snapshot_directory(env.path(SNAPSHOT_DIR_ENV))
            .context("resolve template snapshot directory")?;
        let private = database
            .parent()
            .ok_or_else(|| Failure::new("missing private database directory"))?;
        if state.file_name().is_none_or(|name| {
            matches!(
                name.as_encoded_bytes(),
                b"templates.db"
                    | b"templates.db-wal"
                    | b"templates.db-shm"
                    | b"templates.db-journal"
                    | b"templates.db.lock"
            )
        }) || directory.starts_with(private)
            || private.starts_with(&directory)
        {
            return Err(Failure::new(
                "invalid template database or public snapshot directory",
            ));
        }
        check_files(&state)?;
        check_files(&database)?;
        Ok(Self {
            database,
            directory,
        })
    }

    pub(super) fn require_unused_database(&self) -> Result<(), Failure> {
        for suffix in ["", "-wal", "-shm", "-journal", ".lock"] {
            let mut file = self.database.as_os_str().to_owned();
            file.push(suffix);
            match std::fs::symlink_metadata(file) {
                Err(error) if error.kind() == std::io::ErrorKind::NotFound => {}
                Ok(_) => {
                    return Err(Failure::new(
                        "template database or SQLite companion file already exists",
                    ));
                }
                Err(error) => return Err(Failure::wrap("inspect template database path", error)),
            }
        }
        Ok(())
    }

    pub(super) async fn open(&self) -> Result<SqliteStore, Failure> {
        Renderer::open_owner(&self.database, &self.directory)
            .await
            .context("open SQLite message templates")
    }

    pub(super) async fn check(&self) -> Result<i64, Failure> {
        let paths = self.clone();
        tokio::task::spawn_blocking(move || paths.verify_publication())
            .await
            .context("verify SQLite template publication")?
    }

    fn verify_publication(&self) -> Result<i64, Failure> {
        const LIMIT: u64 = 64 * 1024 * 1024;
        let info = self
            .directory
            .symlink_metadata()
            .context("inspect snapshot directory")?;
        let owner = self
            .database
            .symlink_metadata()
            .context("inspect database owner")?
            .uid();
        if !info.is_dir() || info.mode() & 0o722 != 0o700 || info.uid() != owner {
            return Err(Failure::new("invalid snapshot directory permissions"));
        }
        let path = self.directory.join("templates.snapshot.json");
        let info = path
            .symlink_metadata()
            .context("inspect published templates")?;
        if !info.is_file() || info.len() > LIMIT {
            return Err(Failure::new("invalid or oversized snapshot file"));
        }
        let mut raw = Vec::new();
        std::fs::File::open(path)
            .context("open published templates")?
            .take(LIMIT + 1)
            .read_to_end(&mut raw)
            .context("read published templates")?;
        if raw.len() as u64 > LIMIT {
            return Err(Failure::new("oversized snapshot file"));
        }
        let snapshot: Document =
            serde_json::from_slice(&raw).context("decode published templates")?;
        drop(raw);
        let (generation, mut bundle) =
            inspect::active(&self.database).context("read active template publication")?;
        bundle.entries.sort_unstable();
        if snapshot.version != 1 || generation != snapshot.generation || bundle != snapshot.bundle {
            return Err(Failure::new(
                "template database and worker snapshot disagree",
            ));
        }
        drop(snapshot);
        template::check_entries(&bundle).context("verify hololive template entries")?;
        template::contract()
            .context("build message contract")?
            .validate(bundle)
            .context("verify published templates")?;
        Ok(generation)
    }
}
