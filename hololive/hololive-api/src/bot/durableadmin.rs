use std::error::Error as StdError;
use std::io::{self, Write};
use std::num::NonZeroU32;
use std::process::ExitCode;
use std::time::Duration;

use envutil::Env;
use tokio::time::{Instant, timeout_at};

use crate::bot::durability::{
    self, ManualReviewOutcome, OperatorDecision, Store, StorePathError, WriteOptions,
};

mod flags;
mod table;
#[cfg(test)]
mod tests;

const OPERATOR_TIMEOUT: Duration = Duration::from_secs(30);
const DEFAULT_LIST_LIMIT: i64 = 50;
const MAX_LIST_LIMIT: i64 = 1000;

pub const USAGE: &str = "usage: bot-durable-admin <command> [flags]

commands:
  list-manual-review [--limit=N] [--view=requests|delivery]
  grant-replay   --outbox-id=ID --actor=ACTOR --reason=REASON
  discard        --outbox-id=ID --actor=ACTOR --reason=REASON --observed-iris-state=STATE

list-manual-review, grant-replay and discard attach to the running store at BOT_DURABLE_STORE_PATH.";

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Exit {
    Ok,
    Failed,
    Usage,
}

impl Exit {
    pub const fn code(self) -> u8 {
        match self {
            Self::Ok => 0,
            Self::Failed => 1,
            Self::Usage => 2,
        }
    }
}

impl From<Exit> for ExitCode {
    fn from(exit: Exit) -> Self {
        Self::from(exit.code())
    }
}

pub struct Console<'a> {
    pub stdout: &'a mut (dyn Write + Send),
    pub stderr: &'a mut (dyn Write + Send),
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Decision {
    Grant,
    Discard,
}

impl Decision {
    const fn command(self) -> &'static str {
        match self {
            Self::Grant => "grant-replay",
            Self::Discard => "discard",
        }
    }

    const fn applied(self) -> ManualReviewOutcome {
        match self {
            Self::Grant => ManualReviewOutcome::Replayed,
            Self::Discard => ManualReviewOutcome::Discarded,
        }
    }
}

struct Request {
    decision: OperatorDecision,
    observed_iris_state: String,
}

#[derive(Debug, thiserror::Error)]
enum AdminError {
    #[error("load bot durable store path")]
    StorePath(#[source] StorePathError),
    #[error("bot durable store")]
    Store(#[source] durability::Error),
    #[error("operator command timed out")]
    Timeout,
    #[error("write command output")]
    Output(#[source] io::Error),
}

pub async fn run(args: &[String], env: &Env, console: &mut Console<'_>) -> Exit {
    let Some((command, rest)) = args.split_first() else {
        return usage(console, "missing command");
    };
    match command.as_str() {
        "grant-replay" => run_decision(Decision::Grant, rest, env, console).await,
        "discard" => run_decision(Decision::Discard, rest, env, console).await,
        "list-manual-review" => run_list(rest, env, console).await,
        "help" | "-h" | "--help" => help(console),
        other => usage(console, &format!("unknown command {other:?}")),
    }
}

async fn run_decision(
    decision: Decision,
    args: &[String],
    env: &Env,
    console: &mut Console<'_>,
) -> Exit {
    let request = match parse_request(decision, args) {
        Ok(Some(request)) => request,
        Ok(None) => return help(console),
        Err(message) => return usage(console, &message),
    };
    let attached = with_attached_store(env, async |store| match decision {
        Decision::Grant => store.grant_manual_replay(&request.decision).await,
        Decision::Discard => {
            store
                .discard_manual_review(&request.decision, &request.observed_iris_state)
                .await
        }
    })
    .await;
    let mut failure = attached.failure;
    if let Some(outcome) = attached.value
        && let Err(error) = writeln!(console.stdout, "outcome={}", outcome.as_str())
    {
        failure.get_or_insert(AdminError::Output(error));
    }
    if let Some(error) = failure {
        return report(console, decision.command(), &error);
    }
    if attached.value == Some(decision.applied()) {
        Exit::Ok
    } else {
        Exit::Failed
    }
}

fn parse_request(decision: Decision, args: &[String]) -> Result<Option<Request>, String> {
    let command = decision.command();
    let mut names = vec!["outbox-id", "actor", "reason"];
    if decision == Decision::Discard {
        names.push("observed-iris-state");
    }
    let Some(parsed) = flags::parse(command, args, &names)? else {
        return Ok(None);
    };
    if !parsed.positional.is_empty() {
        return Err(format!(
            "{command} takes no positional arguments, got {}",
            parsed.positional.len()
        ));
    }
    let outbox_id = parsed.int(command, "outbox-id", 0)?;
    if outbox_id <= 0 {
        return Err(format!("{command} requires a positive --outbox-id"));
    }
    Ok(Some(Request {
        decision: OperatorDecision {
            outbox_id,
            actor: parsed.text("actor"),
            reason: parsed.text("reason"),
        },
        observed_iris_state: parsed.text("observed-iris-state"),
    }))
}

enum ListView {
    Requests,
    Delivery,
}

struct ListOptions {
    limit: NonZeroU32,
    view: ListView,
}

async fn run_list(args: &[String], env: &Env, console: &mut Console<'_>) -> Exit {
    let ListOptions { limit, view } = match parse_list(args) {
        Ok(Some(options)) => options,
        Ok(None) => return help(console),
        Err(message) => return usage(console, &message),
    };
    let attached = with_attached_store(env, async |store| match view {
        ListView::Requests => store.manual_review_rows(limit).await.map(table::requests),
        ListView::Delivery => store
            .manual_review_deliveries(limit)
            .await
            .map(table::delivery),
    })
    .await;
    let listing = match (attached.value, attached.failure) {
        (Some(listing), None) => listing,
        (_, failure) => {
            return report(
                console,
                "list manual review rows",
                &failure.unwrap_or(AdminError::Timeout),
            );
        }
    };
    match console.stdout.write_all(listing.as_bytes()) {
        Ok(()) => Exit::Ok,
        Err(error) => report(
            console,
            "write manual review rows",
            &AdminError::Output(error),
        ),
    }
}

fn parse_list(args: &[String]) -> Result<Option<ListOptions>, String> {
    const COMMAND: &str = "list-manual-review";
    let Some(parsed) = flags::parse(COMMAND, args, &["limit", "view"])? else {
        return Ok(None);
    };
    let view = match parsed.get("view") {
        None | Some("requests") => ListView::Requests,
        Some("delivery") => ListView::Delivery,
        Some(_) => {
            return Err(format!(
                "{COMMAND} requires --view=requests or --view=delivery"
            ));
        }
    };
    let limit = parsed.int(COMMAND, "limit", DEFAULT_LIST_LIMIT)?;
    if !parsed.positional.is_empty() || !(1..=MAX_LIST_LIMIT).contains(&limit) {
        return Err(format!(
            "{COMMAND} takes no positional arguments and --limit must be between 1 and {MAX_LIST_LIMIT}"
        ));
    }
    Ok(u32::try_from(limit)
        .ok()
        .and_then(NonZeroU32::new)
        .map(|limit| ListOptions { limit, view }))
}

struct Attached<T> {
    value: Option<T>,
    failure: Option<AdminError>,
}

async fn with_attached_store<T>(
    env: &Env,
    apply: impl AsyncFnOnce(&Store) -> Result<T, durability::Error>,
) -> Attached<T> {
    let deadline = Instant::now() + OPERATOR_TIMEOUT;
    let store = match attach(env, deadline).await {
        Ok(store) => store,
        Err(error) => {
            return Attached {
                value: None,
                failure: Some(error),
            };
        }
    };
    let applied = match timeout_at(deadline, apply(&store)).await {
        Ok(Ok(value)) => Ok(value),
        Ok(Err(error)) => Err(AdminError::Store(error)),
        Err(_) => Err(AdminError::Timeout),
    };
    let closed = store.close().await.map_err(AdminError::Store);
    match applied {
        Ok(value) => Attached {
            value: Some(value),
            failure: closed.err(),
        },
        Err(error) => Attached {
            value: None,
            failure: Some(error),
        },
    }
}

async fn attach(env: &Env, deadline: Instant) -> Result<Store, AdminError> {
    let path = durability::store_path(env).map_err(AdminError::StorePath)?;
    let store = timeout_at(deadline, Store::attach(path))
        .await
        .map_err(|_| AdminError::Timeout)?
        .map_err(AdminError::Store)?;
    Ok(store.with_write(WriteOptions {
        deadline: Some(deadline),
        ..WriteOptions::default()
    }))
}

fn help(console: &mut Console<'_>) -> Exit {
    match writeln!(console.stdout, "{USAGE}") {
        Ok(()) => Exit::Ok,
        Err(_) => Exit::Failed,
    }
}

fn usage(console: &mut Console<'_>, message: &str) -> Exit {
    match write!(console.stderr, "{message}\n\n{USAGE}\n") {
        Ok(()) => Exit::Usage,
        Err(_) => Exit::Failed,
    }
}

fn report(console: &mut Console<'_>, context: &str, error: &AdminError) -> Exit {
    let mut line = String::from(context);
    let mut cause: Option<&(dyn StdError + 'static)> = Some(error);
    while let Some(current) = cause {
        line.push_str(": ");
        line.push_str(&current.to_string());
        cause = current.source();
    }
    let _unreported = writeln!(console.stderr, "{line}");
    Exit::Failed
}
