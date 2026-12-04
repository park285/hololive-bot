#[cfg(test)]
mod tests;

use std::error::Error;
use std::io::Write;

use crate::failure::{Context, Failure, render};
use crate::logging::{self, Guard, redact_diagnostic};
use crate::settings::LoggingSettings;

pub const CHECK_WORKER_PROFILE_FLAG: &str = "--check-worker-profile";

pub fn worker_profile_check(
    args: &[String],
    stderr: &mut impl Write,
    runtime: &str,
    load: impl FnOnce() -> Result<(), Failure>,
) -> Option<u8> {
    if args != [CHECK_WORKER_PROFILE_FLAG] {
        return None;
    }
    let (text, code) = match load() {
        Ok(()) => (format!("{runtime} worker profile valid\n"), 0),
        Err(error) => (
            format!(
                "Failed to load {runtime} worker profile: {}\n",
                render(&error)
            ),
            1,
        ),
    };
    Some(if stderr.write_all(text.as_bytes()).is_ok() {
        code
    } else {
        1
    })
}

pub fn file_logger(settings: &LoggingSettings, file_name: &str) -> Result<Guard, Failure> {
    logging::install(settings, file_name).context("enable file logging")
}

pub fn report(stderr: &mut impl Write, message: &str, error: &(dyn Error + 'static)) -> u8 {
    let _ = writeln!(
        stderr,
        "{}: {}",
        redact_diagnostic(message),
        redact_diagnostic(&render(error))
    );
    1
}

pub fn log_failure(message: &str, error: &(dyn Error + 'static)) {
    let text = render(error);
    tracing::error!(
        error = redact_diagnostic(&text).as_ref(),
        "{}",
        redact_diagnostic(message)
    );
}
