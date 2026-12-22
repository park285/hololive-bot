mod health;
mod listener;
pub mod pobroker;
mod signals;

#[cfg(test)]
mod testkit;
#[cfg(test)]
mod tests;

use std::io::{self, Write};
use std::os::unix::net::UnixListener as StdUnixListener;
use std::sync::{Arc, Mutex, Once, OnceLock, PoisonError};
use std::time::Duration;

use hololive_process::goflag::{self, FlagError, Kind};
use serde::Serialize;

use crate::pobroker::{Broker, ExitReason, ServeError, StartupError};

pub const REVISION: &str = match option_env!("HOLOLIVE_BUILD_REVISION") {
    Some(revision) => revision,
    None => "unknown",
};
pub const VERSION: &str = match option_env!("HOLOLIVE_BUILD_VERSION") {
    Some(version) => version,
    None => "dev",
};

pub type Stderr = Arc<Mutex<dyn Write + Send>>;

const SUCCESS: u8 = 0;
const FAILURE: u8 = 1;
const USAGE: u8 = 2;
const INHERITED_FD: i64 = 3;
const DEFAULT_STARTUP_TIMEOUT: Duration = Duration::from_secs(30);
const MAX_STARTUP_TIMEOUT: Duration = Duration::from_secs(90);
const SPECS: [(&str, Kind); 7] = [
    ("listen-fd", Kind::Value),
    ("socket", Kind::Value),
    ("node", Kind::Value),
    ("worker", Kind::Value),
    ("startup-timeout", Kind::Value),
    ("version", Kind::Bool),
    ("healthcheck", Kind::Bool),
];

#[derive(Debug, Clone, PartialEq, Eq)]
struct Options {
    listen_fd: i64,
    socket: String,
    node: String,
    worker: String,
    startup_timeout: Duration,
    negative_timeout: bool,
    show_version: bool,
    healthcheck: bool,
}

impl Default for Options {
    fn default() -> Self {
        Self {
            listen_fd: 0,
            socket: String::new(),
            node: "/usr/local/bin/node".to_owned(),
            worker: "/app/po-sandbox/src/worker.mjs".to_owned(),
            startup_timeout: DEFAULT_STARTUP_TIMEOUT,
            negative_timeout: false,
            show_version: false,
            healthcheck: false,
        }
    }
}

struct Invalid;

impl From<FlagError> for Invalid {
    fn from(_: FlagError) -> Self {
        Self
    }
}

impl Options {
    fn parse(args: &[String]) -> Option<Self> {
        let mut options = Self::default();
        let rest = goflag::parse(&SPECS, args, |name, value| options.set(name, value)).ok()?;
        let timeout = options.startup_timeout;
        let valid = rest.is_empty()
            && !options.negative_timeout
            && !timeout.is_zero()
            && timeout <= MAX_STARTUP_TIMEOUT;
        valid.then_some(options)
    }

    fn set(&mut self, name: &str, value: Option<&str>) -> Result<(), Invalid> {
        let text = value.unwrap_or_default();
        match name {
            "listen-fd" => self.listen_fd = goflag::parse_int(text).ok_or(Invalid)?,
            "socket" => text.clone_into(&mut self.socket),
            "node" => text.clone_into(&mut self.node),
            "worker" => text.clone_into(&mut self.worker),
            "startup-timeout" => {
                let (negative, timeout) = goflag::parse_duration(text).ok_or(Invalid)?;
                self.negative_timeout = negative;
                self.startup_timeout = timeout;
            }
            "version" => self.show_version = switch(value)?,
            _ => self.healthcheck = switch(value)?,
        }
        Ok(())
    }
}

fn switch(value: Option<&str>) -> Result<bool, Invalid> {
    value.map_or(Ok(true), |value| goflag::parse_bool(value).ok_or(Invalid))
}

pub fn run(args: &[String], stdout: &mut impl Write, stderr: &Stderr) -> u8 {
    let Some(options) = Options::parse(args) else {
        return USAGE;
    };
    if options.show_version {
        return print_version(args, stdout);
    }
    if options.healthcheck {
        if options.socket.is_empty() || options.listen_fd != 0 {
            return USAGE;
        }
        return block_on(health::check(&options.socket, REVISION))
            .map_or(FAILURE, |healthy| if healthy { SUCCESS } else { FAILURE });
    }
    if (options.listen_fd == 0) == options.socket.is_empty()
        || !matches!(options.listen_fd, 0 | INHERITED_FD)
    {
        return USAGE;
    }
    let inherited = (options.listen_fd == INHERITED_FD).then(listener::take_inherited);
    block_on(serve(&options, inherited, stderr)).unwrap_or(FAILURE)
}

fn block_on<F: Future>(future: F) -> Option<F::Output> {
    let runtime = tokio::runtime::Builder::new_current_thread()
        .enable_all()
        .build()
        .ok()?;
    Some(runtime.block_on(future))
}

#[derive(Serialize)]
struct Identity<'a> {
    revision: &'a str,
    version: &'a str,
    goos: &'a str,
    goarch: &'a str,
}

fn print_version(args: &[String], out: &mut impl Write) -> u8 {
    if args.len() != 1 {
        return USAGE;
    }
    let identity = Identity {
        revision: REVISION,
        version: VERSION,
        goos: std::env::consts::OS,
        goarch: goarch(std::env::consts::ARCH),
    };
    let written = serde_json::to_writer(&mut *out, &identity)
        .map_err(io::Error::from)
        .and_then(|()| writeln!(out));
    if written.is_ok() { SUCCESS } else { FAILURE }
}

fn goarch(arch: &str) -> &str {
    match arch {
        "x86_64" => "amd64",
        "aarch64" => "arm64",
        "x86" => "386",
        other => other,
    }
}

pub struct ExitReporter {
    generation: String,
    once: Once,
    stderr: Stderr,
}

impl ExitReporter {
    pub fn new(generation: &str, stderr: Stderr) -> Self {
        Self {
            generation: generation.to_owned(),
            once: Once::new(),
            stderr,
        }
    }

    pub fn report(&self, reason: ExitReason) {
        self.once.call_once(|| {
            let line = format!(
                "po-broker exit reason={reason} generation={}\n",
                self.generation
            );
            write_line(&self.stderr, &line);
        });
    }
}

pub(crate) fn write_line(stderr: &Stderr, line: &str) {
    let _ = stderr
        .lock()
        .unwrap_or_else(PoisonError::into_inner)
        .write_all(line.as_bytes());
}

fn report_startup_failure(stderr: &Stderr, error: &StartupError) {
    write_line(
        stderr,
        &format!(
            "po-broker startup_failure={} cause={:?}\n",
            error.classification(),
            error.to_string()
        ),
    );
}

fn report_failure(stderr: &Stderr, kind: &str, error: &impl ToString) {
    write_line(
        stderr,
        &format!("po-broker {kind} cause={:?}\n", error.to_string()),
    );
}

fn report_serve_error(stderr: &Stderr, exit_reason: Option<ExitReason>, error: &ServeError) {
    match error.startup() {
        Some(startup) if exit_reason == Some(ExitReason::StartupFailed) => {
            report_startup_failure(stderr, startup);
        }
        Some(_) => {}
        None => report_failure(stderr, "serve_failure", error),
    }
}

async fn serve(
    options: &Options,
    inherited: Option<io::Result<StdUnixListener>>,
    stderr: &Stderr,
) -> u8 {
    let broker = Broker::with_stderr(REVISION, &options.node, &options.worker, Arc::clone(stderr));
    let reporter = Arc::new(ExitReporter::new(broker.generation(), Arc::clone(stderr)));
    let bound_socket = Arc::new(OnceLock::new());
    let Ok(watcher) = signals::watch(
        Arc::clone(&reporter),
        broker.clone(),
        Arc::clone(&bound_socket),
    ) else {
        return FAILURE;
    };
    let socket_mode = inherited.is_none();
    let listener = match inherited {
        Some(inherited) => listener::inherited(inherited),
        None => listener::bind(&options.socket).await,
    };
    let Ok(listener) =
        listener.inspect_err(|error| report_failure(stderr, "listener_failure", error))
    else {
        reporter.report(ExitReason::ListenerFailed);
        watcher.finish();
        return FAILURE;
    };
    if socket_mode {
        bound_socket.get_or_init(|| options.socket.clone());
    }
    let served = broker.serve(listener, options.startup_timeout).await;
    if let Err(error) = &served {
        report_serve_error(stderr, broker.exit_reason(), error);
    }
    if let Some(reason) = broker.exit_reason() {
        reporter.report(reason);
    }
    if socket_mode {
        listener::unlink(&options.socket);
    }
    watcher.finish();
    if served.is_ok() { SUCCESS } else { FAILURE }
}
