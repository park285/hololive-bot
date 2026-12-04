use std::io;
use std::process::ExitCode;

fn main() -> ExitCode {
    let args: Vec<String> = std::env::args_os()
        .map(|arg| arg.to_string_lossy().into_owned())
        .collect();
    ExitCode::from(healthprobe::run_main(
        &args,
        &mut io::stdout().lock(),
        &mut io::stderr().lock(),
    ))
}
