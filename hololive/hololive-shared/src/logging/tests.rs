mod backup;
mod files;
mod golden;
mod json;
mod lanes;
mod maintenance;
mod perm;
mod redact;
mod worst;
mod zone;

use std::cell::Cell;
use std::fs;
use std::io::{self, Write};
use std::path::Path;
use std::sync::{Arc, Mutex};
use std::time::{Duration, SystemTime, UNIX_EPOCH};

use time::UtcOffset;

use super::{Builder, Guard, Subscriber, lock};
use crate::settings::{LogLevel, LoggingSettings};

pub(super) const FILE: &str = "bot.log";
pub(super) const START: Duration = Duration::from_secs(1_700_000_000);

thread_local! {
    static NOW: Cell<Duration> = const { Cell::new(START) };
}

pub(super) fn set_now(at: Duration) {
    NOW.with(|now| now.set(at));
}

pub(super) fn clock() -> SystemTime {
    UNIX_EPOCH + NOW.with(Cell::get)
}

pub(super) fn config(dir: &Path) -> LoggingSettings {
    LoggingSettings {
        level: LogLevel::Debug,
        dir: dir.display().to_string(),
        max_size_mb: 100,
        max_backups: 5,
        max_age_days: 30,
        compress: true,
    }
}

#[derive(Clone, Default)]
pub(super) struct Sink(Arc<Mutex<Vec<u8>>>);

impl Sink {
    pub(super) fn lines(&self) -> Vec<String> {
        String::from_utf8(lock(&self.0).clone())
            .expect("stdout is UTF-8")
            .split_inclusive('\n')
            .map(str::to_owned)
            .collect()
    }
}

impl Write for Sink {
    fn write(&mut self, bytes: &[u8]) -> io::Result<usize> {
        lock(&self.0).extend_from_slice(bytes);
        Ok(bytes.len())
    }

    fn flush(&mut self) -> io::Result<()> {
        Ok(())
    }
}

pub(super) fn start(config: &LoggingSettings, sink: &Sink) -> (Subscriber, Guard) {
    Builder::new(config, FILE)
        .stdout(sink.clone())
        .clock(clock)
        .offset(UtcOffset::UTC)
        .build()
        .expect("logger builds")
}

pub(super) fn file_lines(path: &Path) -> Vec<String> {
    fs::read_to_string(path)
        .expect("log file is readable")
        .split_inclusive('\n')
        .map(str::to_owned)
        .collect()
}

pub(super) fn without_source(line: &str) -> String {
    let Some(start) = line.find(",\"source\":\"") else {
        return line.to_owned();
    };
    let value = start + ",\"source\":\"".len();
    let end = value + line[value..].find('"').expect("source value ends");
    format!("{}{}", &line[..start], &line[end + 1..])
}
