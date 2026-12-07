use std::io;
use std::process::ExitCode;

use envutil::Env;
use hololive_api::cmd::{self, Invocation};

fn main() -> ExitCode {
    let args: Vec<String> = std::env::args_os()
        .skip(1)
        .map(|arg| arg.to_string_lossy().into_owned())
        .collect();
    let env = Env::from_process();
    let invocation = Invocation {
        args: &args,
        env: &env,
    };
    ExitCode::from(cmd::run(&invocation, &mut io::stderr()))
}
