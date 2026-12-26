#![expect(
    clippy::disallowed_types,
    reason = "the alarm worker starts the X Spaces helper process"
)]

use std::ffi::OsString;
use std::fmt;
use std::future::Future;
use std::io;
use std::ops::RangeInclusive;
use std::path::PathBuf;
use std::process::Stdio;
use std::time::Duration;

use hololive_shared::rfc3339::Timestamp;
use hololive_store::xspaces::{Cookies, ErrorCode};
use serde::{Deserialize, Serialize};
use thiserror::Error;
use tokio::io::{AsyncBufReadExt as _, AsyncReadExt as _, AsyncWriteExt as _, BufReader};
use tokio::process::{Child, ChildStdin, ChildStdout, Command};
use tokio::sync::Mutex;
use zeroize::Zeroizing;

#[cfg(test)]
mod tests;

const HELPER_PROGRAM: &str = "/usr/local/bin/node";
const HELPER_HEAP_FLAG: &str = "--max-old-space-size=256";
const HELPER_SCRIPT: &str = "/app/xspaces/src/serve.mjs";
const EXCHANGE_LIMIT: Duration = Duration::from_secs(90);
const OUTPUT_LIMIT: u64 = 256 * 1024;
const SPACES_LIMIT: usize = 100;
const API_CODES_LIMIT: usize = 8;
const COOLDOWN_LIMIT: u64 = 86_400;
const HTTP_STATUS: RangeInclusive<u16> = 100..=599;
const NODE_ERROR_CODE_CHARS: usize = 64;
const HELPER_OUTPUT_STAGE: &str = "helper_output";
const STAGES: [&str; 5] = ["input", "library", "app_shell", "transaction", "collect"];
const ERROR_NAMES: [&str; 8] = [
    "Error",
    "TypeError",
    "SyntaxError",
    "RangeError",
    "ReferenceError",
    "AbortError",
    "TimeoutError",
    "other",
];

pub trait Collector: Send + Sync {
    fn collect(
        &self,
        cookies: &Cookies,
        user_ids: &[String],
    ) -> impl Future<Output = Result<Vec<Observation>, CollectionError>> + Send;
}

#[derive(Clone, Debug, Default, PartialEq, Eq, Deserialize)]
#[serde(default, deny_unknown_fields)]
pub struct Observation {
    pub space_id: String,
    pub creator_id: String,
    pub title: String,
    pub started_at: Timestamp,
}

#[derive(Clone, Debug, PartialEq, Eq, Error)]
#[error("X spaces collection: {} ({})", self.code, self.detail)]
pub struct CollectionError {
    pub code: ErrorCode,
    pub cooldown: Duration,
    pub detail: Box<Detail>,
}

#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct Detail {
    pub http_status: u16,
    pub api_codes: Vec<u16>,
    pub stage: &'static str,
    pub error_name: &'static str,
    pub error_code: String,
    pub process: String,
}

impl CollectionError {
    pub fn new(code: ErrorCode) -> Self {
        Self {
            code,
            cooldown: Duration::ZERO,
            detail: Box::default(),
        }
    }

    fn helper_output(process: String) -> Self {
        Self {
            detail: Box::new(Detail {
                stage: HELPER_OUTPUT_STAGE,
                process,
                ..Detail::default()
            }),
            ..Self::new(ErrorCode::CollectorFailed)
        }
    }
}

impl fmt::Display for Detail {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        let labels = [
            ("stage", self.stage),
            ("error_name", self.error_name),
            ("error_code", self.error_code.as_str()),
        ];
        for (label, value) in labels.into_iter().filter(|(_, value)| !value.is_empty()) {
            write!(f, "{label}={value} ")?;
        }
        if !self.process.is_empty() {
            write!(f, "process={:?} ", self.process)?;
        }
        write!(
            f,
            "http_status={} api_codes={:?}",
            self.http_status, self.api_codes
        )
    }
}

pub struct ProcessCollector {
    program: OsString,
    args: Vec<OsString>,
    dir: Option<PathBuf>,
    limit: Duration,
    resident: Mutex<Option<Helper>>,
}

struct Helper {
    child: Child,
    stdin: ChildStdin,
    stdout: BufReader<ChildStdout>,
}

#[derive(Serialize)]
struct Request<'a> {
    user_ids: &'a [String],
    cookies: &'a Cookies,
}

#[derive(Default, Deserialize)]
#[serde(default, deny_unknown_fields)]
struct Report {
    spaces: Option<Vec<Observation>>,
    error: String,
    stage: String,
    error_name: String,
    error_code: String,
    cooldown_seconds: i64,
    http_status: i64,
    api_codes: Vec<i64>,
}

enum Decoded {
    Spaces(Vec<Observation>),
    Reported(CollectionError),
    Malformed,
}

impl ProcessCollector {
    pub fn node() -> Self {
        Self {
            program: HELPER_PROGRAM.into(),
            args: vec![HELPER_HEAP_FLAG.into(), HELPER_SCRIPT.into()],
            dir: None,
            limit: EXCHANGE_LIMIT,
            resident: Mutex::default(),
        }
    }

    fn spawn(&self) -> io::Result<Helper> {
        let mut command = Command::new(&self.program);
        command
            .args(&self.args)
            .env_clear()
            .env("LANG", "C.UTF-8")
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .stderr(Stdio::null())
            .kill_on_drop(true);
        if let Some(dir) = &self.dir {
            command.current_dir(dir);
        }
        let mut child = command.spawn()?;
        let (Some(stdin), Some(stdout)) = (child.stdin.take(), child.stdout.take()) else {
            return Err(io::Error::other("X collector pipes are missing"));
        };
        Ok(Helper {
            child,
            stdin,
            stdout: BufReader::new(stdout),
        })
    }
}

impl Collector for ProcessCollector {
    async fn collect(
        &self,
        cookies: &Cookies,
        user_ids: &[String],
    ) -> Result<Vec<Observation>, CollectionError> {
        let request = request(cookies, user_ids)?;
        let mut resident = self.resident.lock().await;
        let mut helper = match resident.take().and_then(Helper::alive) {
            Some(helper) => helper,
            None => self
                .spawn()
                .map_err(|error| CollectionError::helper_output(error.to_string()))?,
        };
        let Ok(exchanged) = tokio::time::timeout(self.limit, helper.exchange(&request)).await
        else {
            helper.stop().await;
            return Err(CollectionError::new(ErrorCode::Timeout));
        };
        match exchanged.map(|line| decode(&line)) {
            Ok(Decoded::Spaces(spaces)) => {
                *resident = Some(helper);
                Ok(spaces)
            }
            Ok(Decoded::Reported(failure)) => {
                *resident = Some(helper);
                Err(failure)
            }
            Ok(Decoded::Malformed) | Err(_) => {
                Err(CollectionError::helper_output(helper.stop().await))
            }
        }
    }
}

impl Helper {
    fn alive(mut self) -> Option<Self> {
        matches!(self.child.try_wait(), Ok(None)).then_some(self)
    }

    async fn exchange(&mut self, request: &[u8]) -> io::Result<Vec<u8>> {
        self.stdin.write_all(request).await?;
        self.stdin.flush().await?;
        let mut line = Vec::new();
        (&mut self.stdout)
            .take(OUTPUT_LIMIT)
            .read_until(b'\n', &mut line)
            .await?;
        if line.pop() == Some(b'\n') {
            Ok(line)
        } else {
            Err(io::Error::new(
                io::ErrorKind::InvalidData,
                "X collector response is unterminated or exceeds limit",
            ))
        }
    }

    async fn stop(mut self) -> String {
        if let Err(error) = self.child.start_kill() {
            return error.to_string();
        }
        match self.child.wait().await {
            Ok(status) => status.to_string(),
            Err(error) => error.to_string(),
        }
    }
}

fn request(cookies: &Cookies, user_ids: &[String]) -> Result<Zeroizing<Vec<u8>>, CollectionError> {
    let mut line = Zeroizing::new(Vec::with_capacity(2048 + user_ids.len() * 32));
    serde_json::to_writer(&mut *line, &Request { user_ids, cookies })
        .map_err(|_| CollectionError::new(ErrorCode::CollectorFailed))?;
    line.push(b'\n');
    Ok(line)
}

fn decode(line: &[u8]) -> Decoded {
    let Ok(report) = serde_json::from_slice::<Report>(line) else {
        return Decoded::Malformed;
    };
    if !report.error.is_empty() {
        return Decoded::Reported(report.failure());
    }
    match report.spaces {
        Some(spaces) if spaces.len() <= SPACES_LIMIT => Decoded::Spaces(spaces),
        _ => Decoded::Malformed,
    }
}

impl Report {
    fn failure(self) -> CollectionError {
        self.classified()
            .unwrap_or_else(|| CollectionError::new(ErrorCode::InvalidResponse))
    }

    fn classified(self) -> Option<CollectionError> {
        let code = self
            .error
            .parse::<ErrorCode>()
            .ok()
            .filter(|code| *code != ErrorCode::AuthenticationPending)?;
        let cooldown = u64::try_from(self.cooldown_seconds)
            .ok()
            .filter(|seconds| *seconds <= COOLDOWN_LIMIT)?;
        Some(CollectionError {
            code,
            cooldown: Duration::from_secs(cooldown),
            detail: Box::new(self.detail(code)?),
        })
    }

    fn detail(self, code: ErrorCode) -> Option<Detail> {
        let stage = STAGES.into_iter().find(|stage| *stage == self.stage)?;
        let error_name = self.error_name(code)?;
        let http_status = u16::try_from(self.http_status)
            .ok()
            .filter(|status| *status == 0 || HTTP_STATUS.contains(status))?;
        let api_codes = self.api_codes()?;
        Some(Detail {
            http_status,
            api_codes,
            stage,
            error_name,
            error_code: self.error_code,
            process: String::new(),
        })
    }

    fn error_name(&self, code: ErrorCode) -> Option<&'static str> {
        if code != ErrorCode::CollectorFailed {
            return (self.error_name.is_empty() && self.error_code.is_empty()).then_some("");
        }
        ERROR_NAMES
            .into_iter()
            .find(|name| *name == self.error_name)
            .filter(|_| node_error_code(&self.error_code))
    }

    fn api_codes(&self) -> Option<Vec<u16>> {
        if self.api_codes.len() > API_CODES_LIMIT {
            return None;
        }
        self.api_codes
            .iter()
            .map(|code| u16::try_from(*code).ok())
            .collect()
    }
}

fn node_error_code(code: &str) -> bool {
    let mut bytes = code.bytes();
    bytes.next().is_none_or(|first| {
        first.is_ascii_uppercase()
            && code.len() <= NODE_ERROR_CODE_CHARS
            && bytes.all(|byte| byte.is_ascii_uppercase() || byte.is_ascii_digit() || byte == b'_')
    })
}
