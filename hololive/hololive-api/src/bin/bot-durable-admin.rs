use std::io;
use std::process::ExitCode;

use envutil::Env;
use hololive_bot_durability::durableadmin::{self, Console};
use tokio::signal::unix::{SignalKind, signal};

#[tokio::main(flavor = "current_thread")]
async fn main() -> ExitCode {
    let args: Vec<String> = std::env::args_os()
        .skip(1)
        .map(|arg| arg.to_string_lossy().into_owned())
        .collect();
    let (mut interrupt, mut terminate) = match (
        signal(SignalKind::interrupt()),
        signal(SignalKind::terminate()),
    ) {
        (Ok(interrupt), Ok(terminate)) => (interrupt, terminate),
        (Err(error), _) | (_, Err(error)) => {
            eprintln!("bot-durable-admin failed: install signal handlers: {error}");
            return ExitCode::FAILURE;
        }
    };
    let env = Env::from_process();
    let mut stdout = io::stdout();
    let mut stderr = io::stderr();
    let mut console = Console {
        stdout: &mut stdout,
        stderr: &mut stderr,
    };
    tokio::select! {
        exit = durableadmin::run(&args, &env, &mut console) => ExitCode::from(exit),
        _ = interrupt.recv() => interrupted("SIGINT"),
        _ = terminate.recv() => interrupted("SIGTERM"),
    }
}

fn interrupted(signal: &str) -> ExitCode {
    eprintln!(
        "bot-durable-admin interrupted by {signal}: the command outcome is unknown; check list-manual-review before retrying"
    );
    ExitCode::FAILURE
}
