use std::io;
use std::process::ExitCode;
use std::sync::{Arc, Mutex};

use hololive_po_broker::{Stderr, run};

fn main() -> ExitCode {
    let args: Vec<String> = std::env::args_os()
        .skip(1)
        .map(|arg| arg.to_string_lossy().into_owned())
        .collect();
    let stderr: Stderr = Arc::new(Mutex::new(io::stderr()));
    ExitCode::from(run(&args, &mut io::stdout().lock(), &stderr))
}
