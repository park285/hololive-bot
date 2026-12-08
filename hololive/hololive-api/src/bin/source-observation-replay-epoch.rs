use std::io;
use std::process::ExitCode;

use envutil::Env;
use hololive_api::replay_epoch;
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
            eprintln!("source-observation-replay-epoch failed: install signal handlers: {error}");
            return ExitCode::FAILURE;
        }
    };
    let stop = async {
        tokio::select! {
            _ = interrupt.recv() => {}
            _ = terminate.recv() => {}
        }
    };
    let env = Env::from_process();
    let code = replay_epoch::run(&args, &env, stop, &mut io::stderr().lock()).await;
    ExitCode::from(code)
}
