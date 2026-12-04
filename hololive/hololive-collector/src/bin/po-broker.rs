use std::io;
use std::process::ExitCode;
use std::sync::{Arc, Mutex};

use hololive_collector::cmd::po_broker::{self, Stderr};

fn main() -> ExitCode {
    let args: Vec<String> = std::env::args_os()
        .skip(1)
        .map(|arg| arg.to_string_lossy().into_owned())
        .collect();
    let stderr: Stderr = Arc::new(Mutex::new(io::stderr()));
    ExitCode::from(po_broker::run(&args, &mut io::stdout().lock(), &stderr))
}
