use std::io;
use std::process::ExitCode;

use envutil::Env;
use hololive_collector::cmd::collector::{self, Invocation};

fn main() -> ExitCode {
    let args: Vec<String> = std::env::args_os()
        .skip(1)
        .map(|arg| arg.to_string_lossy().into_owned())
        .collect();
    let env_names: Vec<String> = std::env::vars_os()
        .map(|(name, _)| name.to_string_lossy().into_owned())
        .collect();
    let env = Env::from_process();
    let invocation = Invocation {
        args: &args,
        env: &env,
        env_names: &env_names,
    };
    ExitCode::from(collector::run(
        &invocation,
        &mut io::stdout().lock(),
        &mut io::stderr().lock(),
    ))
}
