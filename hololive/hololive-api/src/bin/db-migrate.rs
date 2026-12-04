use std::io;
use std::process::ExitCode;
use std::time::Duration;

use envutil::Env;
use hololive_api::db_migrate;
use tokio::signal::unix::{SignalKind, signal};

const COMMAND_TIMEOUT: Duration = Duration::from_mins(15);

#[tokio::main(flavor = "current_thread")]
async fn main() -> ExitCode {
    if let Err(error) =
        tracing::subscriber::set_global_default(db_migrate::TextLog::new(io::stderr()))
    {
        eprintln!("db-migrate failed: install logger: {error}");
        return ExitCode::FAILURE;
    }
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
            eprintln!("db-migrate failed: install signal handlers: {error}");
            return ExitCode::FAILURE;
        }
    };
    let stop = async {
        tokio::select! {
            _ = interrupt.recv() => {}
            _ = terminate.recv() => {}
            () = tokio::time::sleep(COMMAND_TIMEOUT) => {}
        }
    };
    let env = Env::from_process();
    let command = db_migrate::Command {
        args: &args,
        env: &env,
        deployment_only: cfg!(feature = "deployment-only"),
    };
    let outcome = db_migrate::run(command, stop, &mut io::stdout().lock()).await;
    ExitCode::from(db_migrate::report(&outcome, &mut io::stderr().lock()))
}
