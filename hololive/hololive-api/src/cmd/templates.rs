use std::io::{Read, Write};

use crate::template_store::Paths;
use envutil::Env;
use hololive_db::database;
use hololive_shared::failure::{Context, Failure};
use hololive_shared::runtimepolicy::{
    ENVIRONMENT_PRODUCTION, POSTGRES_RUNTIME_ROLE_USER, validate_postgres_ssl_mode,
};
use hololive_shared::settings::PostgresSettings;
use hololive_store::template;
use templates::{Bundle, Entry, Key, Scope};
use templates_sqlite::{Operation, Publication, SnapshotPublisher, SqliteStore, Status};

use super::BOT_POOL;

#[cfg(test)]
mod tests;

#[derive(serde::Serialize)]
struct Response {
    #[serde(flatten)]
    status: Status,
    #[serde(flatten)]
    publication: Option<Publication>,
}

fn import_source(env: &Env) -> Result<PostgresSettings, Failure> {
    let mut source =
        PostgresSettings::endpoint_from_env(env).context("load template source endpoint")?;
    if source.user.trim() != POSTGRES_RUNTIME_ROLE_USER {
        return Err(Failure::new(format!(
            "template import requires POSTGRES_USER={POSTGRES_RUNTIME_ROLE_USER}"
        )));
    }
    validate_postgres_ssl_mode(
        env.get("APP_ENV").unwrap_or(ENVIRONMENT_PRODUCTION),
        &source.ssl_mode,
        &source.socket_path,
    )
    .context("validate template source transport")?;
    source.pool_max_conns = 1;
    Ok(source)
}

async fn init(env: &Env, paths: &Paths) -> Result<SqliteStore, Failure> {
    paths.require_unused_database()?;
    let pool = database::open_runtime(&import_source(env)?, BOT_POOL, env)
        .await
        .context("open template import source")?;
    let bundle = template::import(&pool).await;
    pool.close();
    let bundle = bundle.context("import PostgreSQL templates")?;
    let publisher = SnapshotPublisher::open(&paths.directory)
        .await
        .context("lock template snapshot directory")?;
    let store = SqliteStore::create(
        &paths.database,
        template::contract().context("build message contract")?,
        bundle,
        Operation {
            id: "postgres-initial".into(),
            expected_generation: 0,
            actor: "hololive-api".into(),
            reason: "initial PostgreSQL import".into(),
        },
    )
    .await
    .context("create template database")?;
    if let Err(error) = store.attach_publisher(publisher).await {
        store
            .close()
            .await
            .context("close template database after export failure")?;
        return Err(Failure::wrap(
            "initial generation committed, snapshot export failed",
            error,
        ));
    }
    Ok(store)
}

fn operation(base: &str, id: &str, actor: &str, reason: &str) -> Result<Operation, Failure> {
    Ok(Operation {
        expected_generation: base.parse().context("parse expected generation")?,
        id: id.to_owned(),
        actor: actor.to_owned(),
        reason: reason.to_owned(),
    })
}

enum Command {
    Init,
    Status,
    Operation(String),
    Export,
    Publish(Operation, Bundle),
    Set(Operation, Entry),
    Rollback(Operation, i64),
}

const USAGE: &str = "templates init|check|status|operation ID|export|set BASE ID ACTOR REASON KEY FORMAT FILE [CHANNEL]|publish BASE ID ACTOR REASON FILE|rollback BASE ID ACTOR REASON TARGET";
const BUNDLE_LIMIT: u64 = 64 * 1024 * 1024;

fn read_limited(file: &str, limit: u64, label: &str) -> Result<Vec<u8>, Failure> {
    let input = std::fs::File::open(file).context(format!("read {label}"))?;
    let mut raw = Vec::new();
    input
        .take(limit.saturating_add(1))
        .read_to_end(&mut raw)
        .context(format!("read {label}"))?;
    if raw.len() as u64 > limit {
        return Err(Failure::new(format!("oversized {label}")));
    }
    Ok(raw)
}

impl Command {
    fn parse(args: &[String]) -> Result<Self, Failure> {
        match args {
            [action] if action == "init" => Ok(Self::Init),
            [action] if action == "status" => Ok(Self::Status),
            [action, id] if action == "operation" => Ok(Self::Operation(id.clone())),
            [action] if action == "export" => Ok(Self::Export),
            [action, base, id, actor, reason, rest @ ..] => {
                Self::edit(action, operation(base, id, actor, reason)?, rest)
            }
            _ => Err(Failure::new(USAGE)),
        }
    }

    fn edit(action: &str, op: Operation, args: &[String]) -> Result<Self, Failure> {
        match (action, args) {
            ("publish", [file]) => {
                let raw = read_limited(file, BUNDLE_LIMIT, "template bundle")?;
                let bundle =
                    serde_json::from_slice::<Bundle>(&raw).context("decode template bundle")?;
                template::check_entries(&bundle).context("validate template entries")?;
                Ok(Self::Publish(op, bundle))
            }
            ("set", [key, variant, file, channel @ ..]) if channel.len() <= 1 => {
                if !channel.is_empty() && !template::channel_target(key) {
                    return Err(Failure::new("template has no channel-specific target"));
                }
                let raw = read_limited(file, BUNDLE_LIMIT, "template body")?;
                let body = String::from_utf8(raw).context("decode template body")?;
                let entry = Entry {
                    key: Key::new(key, "ko", variant),
                    scope: channel
                        .first()
                        .cloned()
                        .map_or(Scope::Global, Scope::Channel),
                    body,
                };
                Ok(Self::Set(op, entry))
            }
            ("rollback", [target]) => Ok(Self::Rollback(
                op,
                target.parse::<i64>().context("parse rollback generation")?,
            )),
            _ => Err(Failure::new(USAGE)),
        }
    }

    async fn open(&self, env: &Env, paths: &Paths) -> Result<SqliteStore, Failure> {
        match self {
            Self::Init => init(env, paths).await,
            Self::Status | Self::Operation(_) => SqliteStore::open(
                &paths.database,
                template::contract().context("build template contract")?,
            )
            .await
            .context("open template database"),
            Self::Export | Self::Set(..) | Self::Publish(..) | Self::Rollback(..) => {
                paths.open().await
            }
        }
    }

    async fn apply(self, store: &SqliteStore) -> Result<String, Failure> {
        let publication = match self {
            Self::Init | Self::Export => None,
            Self::Status => {
                template::check_entries(store.snapshot().bundle())
                    .context("validate stored templates")?;
                None
            }
            Self::Operation(id) => {
                let receipt = store
                    .operation(&id)
                    .await
                    .context("read template operation")?;
                return serde_json::to_string(&receipt).context("encode template operation");
            }
            Self::Publish(op, bundle) => {
                check_channels(store, op.expected_generation, &bundle).await?;
                Some(
                    store
                        .publish(op, bundle)
                        .await
                        .context("publish templates")?,
                )
            }
            Self::Set(op, entry) => Some(set_entry(store, op, entry).await?),
            Self::Rollback(op, target) => Some(rollback(store, op, target).await?),
        };
        response(store, publication).await
    }
}

async fn set_entry(
    store: &SqliteStore,
    op: Operation,
    entry: Entry,
) -> Result<Publication, Failure> {
    let mut bundle = store
        .bundle_at(op.expected_generation)
        .await
        .context("read base generation")?;
    bundle.id = format!("edit/{}", op.id);
    bundle
        .entries
        .retain(|e| e.key != entry.key || e.scope != entry.scope);
    bundle.entries.push(entry);
    template::check_entries(&bundle).context("validate template entries")?;
    store.publish(op, bundle).await.context("publish template")
}

async fn rollback(store: &SqliteStore, op: Operation, target: i64) -> Result<Publication, Failure> {
    let prior = store
        .bundle_at(target)
        .await
        .context("read rollback generation")?;
    template::check_entries(&prior).context("validate rollback templates")?;
    store
        .rollback(op, target)
        .await
        .context("rollback templates")
}

async fn response(
    store: &SqliteStore,
    publication: Option<Publication>,
) -> Result<String, Failure> {
    let status = store.status().await.context("read publication status")?;
    if status
        .exported_generation
        .is_some_and(|n| n != status.stored_generation)
    {
        return Err(Failure::new(
            "publication committed, snapshot export pending",
        ));
    }
    serde_json::to_string(&Response {
        status,
        publication,
    })
    .context("encode template status")
}

async fn check_channels(
    store: &SqliteStore,
    generation: i64,
    bundle: &Bundle,
) -> Result<(), Failure> {
    let mut dormant = bundle
        .entries
        .iter()
        .filter(|entry| unsupported_channel(entry))
        .peekable();
    if dormant.peek().is_none() {
        return Ok(());
    }
    let prior = store
        .bundle_at(generation)
        .await
        .context("read original channel entries")?;
    let originals: std::collections::BTreeSet<_> = prior
        .entries
        .iter()
        .filter(|entry| unsupported_channel(entry))
        .collect();
    if dormant.any(|entry| !originals.contains(entry)) {
        return Err(Failure::new("template has no channel-specific target"));
    }
    Ok(())
}

fn unsupported_channel(entry: &Entry) -> bool {
    matches!(entry.scope, Scope::Channel(_)) && !template::channel_target(&entry.key.name)
}

pub(super) async fn run(env: &Env, args: &[String]) -> Result<(), Failure> {
    if args == ["check"] {
        let generation = Paths::load(env)?.check().await?;
        return writeln!(std::io::stdout().lock(), "{{\"generation\":{generation}}}")
            .context("write template check result");
    }
    let command = Command::parse(args)?;
    let paths = Paths::load(env)?;
    let store = command.open(env, &paths).await?;
    let result = command.apply(&store).await;
    let closed = store.close().await.context("close template database");
    let response = result?;
    closed?;
    writeln!(std::io::stdout().lock(), "{response}").context("write template result")
}
