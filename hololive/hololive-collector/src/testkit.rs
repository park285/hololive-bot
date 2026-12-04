use std::collections::BTreeMap;
use std::fmt::Write as _;
use std::future::Future;
use std::io;
use std::time::Duration;

use bytes::Bytes;
use hololive_shared::contracts::sourceobservation::{
    LeaseProof, ObservationKind as Kind, Provider,
};
use hololive_shared::rfc3339::Timestamp;
use serde::Deserialize;

use tokio::io::{AsyncBufReadExt, AsyncRead, AsyncReadExt, AsyncWrite, AsyncWriteExt, BufReader};

pub const FAKE_NODE_DIR: &str = concat!(env!("CARGO_MANIFEST_DIR"), "/testdata/fake-node");

pub fn fake_node(name: &str) -> String {
    format!("{FAKE_NODE_DIR}/{name}.sh")
}

#[derive(Debug)]
pub struct Exchange {
    pub status: u16,
    pub headers: Vec<(String, String)>,
    pub body: Vec<u8>,
}

impl Exchange {
    pub fn header(&self, name: &str) -> Option<&str> {
        self.headers
            .iter()
            .find(|(header, _)| header.eq_ignore_ascii_case(name))
            .map(|(_, value)| value.as_str())
    }

    pub fn json(&self) -> serde_json::Value {
        serde_json::from_slice(&self.body).expect("response body is JSON")
    }
}

pub struct Outgoing<'a> {
    pub method: &'a str,
    pub path: &'a str,
    pub content_type: Option<&'a str>,
    pub body: Option<&'a [u8]>,
}

pub struct Client<S> {
    stream: BufReader<S>,
}

impl<S: AsyncRead + AsyncWrite + Unpin> Client<S> {
    pub fn new(stream: S) -> Self {
        Self {
            stream: BufReader::new(stream),
        }
    }

    pub async fn send(&mut self, outgoing: Outgoing<'_>) -> io::Result<Exchange> {
        let Outgoing {
            method,
            path,
            content_type,
            body,
        } = outgoing;
        let mut request = format!("{method} {path} HTTP/1.1\r\nHost: po-broker\r\n");
        if let Some(content_type) = content_type {
            write!(request, "Content-Type: {content_type}\r\n").map_err(io::Error::other)?;
        }
        if let Some(body) = body {
            write!(request, "Content-Length: {}\r\n", body.len()).map_err(io::Error::other)?;
        }
        request.push_str("\r\n");
        let stream = self.stream.get_mut();
        stream.write_all(request.as_bytes()).await?;
        stream.write_all(body.unwrap_or_default()).await?;
        self.receive(method == "HEAD").await
    }

    pub async fn json(&mut self, method: &str, path: &str, body: &str) -> io::Result<Exchange> {
        let content_type = (!body.is_empty()).then_some("application/json");
        let body = (!body.is_empty()).then_some(body.as_bytes());
        self.send(Outgoing {
            method,
            path,
            content_type,
            body,
        })
        .await
    }

    pub async fn write_raw(&mut self, data: &[u8]) -> io::Result<()> {
        self.stream.get_mut().write_all(data).await
    }

    pub async fn receive(&mut self, head_only: bool) -> io::Result<Exchange> {
        let mut line = String::new();
        self.stream.read_line(&mut line).await?;
        let status = line
            .split(' ')
            .nth(1)
            .and_then(|status| status.parse().ok())
            .ok_or_else(|| io::Error::other(format!("malformed status line {line:?}")))?;
        let mut headers = Vec::new();
        loop {
            line.clear();
            self.stream.read_line(&mut line).await?;
            let Some((name, value)) = line.trim_end().split_once(':') else {
                break;
            };
            headers.push((name.to_owned(), value.trim().to_owned()));
        }
        let mut exchange = Exchange {
            status,
            headers,
            body: Vec::new(),
        };
        let length = exchange
            .header("content-length")
            .and_then(|length| length.parse().ok())
            .unwrap_or(0);
        exchange.body.resize(if head_only { 0 } else { length }, 0);
        self.stream.read_exact(&mut exchange.body).await?;
        Ok(exchange)
    }

    pub async fn closed(&mut self) -> bool {
        let mut byte = [0; 1];
        matches!(self.stream.read(&mut byte).await, Ok(0) | Err(_))
    }
}

pub struct Fixed(pub Bytes);

impl Fixed {
    pub fn new(body: &str) -> Self {
        Self(Bytes::copy_from_slice(body.as_bytes()))
    }
}

impl crate::providerhttp::Fetch for Fixed {
    fn fetch(&self) -> impl Future<Output = Result<Bytes, crate::collecterr::CollectError>> + Send {
        std::future::ready(Ok(self.0.clone()))
    }
}

pub fn http_client(provider: Provider) -> crate::providerhttp::ProviderHttpClient {
    crate::providerhttp::ProviderHttpClient::new(&crate::providerhttp::TransportConfig {
        provider,
        request_timeout: Duration::from_secs(5),
        connect_timeout: Duration::from_secs(2),
        response_header_timeout: Duration::from_secs(2),
        idle_timeout: Duration::from_secs(30),
        max_conns: 4,
        max_idle_conns: 2,
    })
    .expect("provider HTTP client")
}

const GENERATION: i64 = 7;
const CHANNELS: [&str; 5] = ["UC1", "UC2", "UC3", "UC_A", "UC_B"];

fn targets(job: crate::collection::JobKind) -> crate::collection::TargetSnapshot {
    use crate::collection::{JobMembership, SCHEDULE_SUBJECT, TargetSnapshot};
    let contract = job.contract();
    let requested = contract.requested_kinds();
    if contract.membership() == JobMembership::ExactSubject {
        let enabled = BTreeMap::from([(Kind::Schedule, true)]);
        return TargetSnapshot::exact(GENERATION, SCHEDULE_SUBJECT, requested, &enabled)
            .expect("exact targets");
    }
    let rows = requested
        .iter()
        .map(|&kind| {
            let subjects: &[&str] = if kind == Kind::Schedule {
                &[SCHEDULE_SUBJECT]
            } else {
                &CHANNELS
            };
            (
                kind,
                subjects.iter().map(|&subject| subject.to_owned()).collect(),
            )
        })
        .collect();
    TargetSnapshot::projection(GENERATION, requested, rows, 100).expect("projection targets")
}

pub fn run_input(
    job: crate::collection::JobKind,
    live_generation: i64,
) -> crate::collection::RunInput {
    use crate::collection::{ContractSnapshot, RunInput, RunPlan};
    let contract = job.contract();
    let values = contract
        .emissions()
        .iter()
        .map(|&kind| {
            (
                kind,
                if kind == Kind::LiveSnapshot {
                    live_generation
                } else {
                    1
                },
            )
        })
        .collect();
    RunInput::new(RunPlan {
        job,
        subject: contract.lease_subject().expect("lease subject").to_owned(),
        lease: LeaseProof {
            job_key: "job-1".to_owned(),
            collection_job_kind: job.as_str().to_owned(),
            owner_instance: "collector-a".to_owned(),
            fence_epoch: 3,
            projection_generation: GENERATION,
            scheduled_for: Timestamp::new(time::OffsetDateTime::now_utc()).expect("now"),
        },
        contracts: ContractSnapshot::new(contract.emissions(), &values).expect("contracts"),
        targets: targets(job),
        max_pages: 1,
        max_success_response_bytes: 1 << 20,
    })
    .expect("run input")
}

#[derive(Deserialize)]
pub struct Collect {
    pub case: String,
    pub job: String,
    pub body: String,
    pub envelopes: Option<Vec<Observed>>,
    pub error: Option<Failure>,
}

#[derive(Debug, Deserialize, PartialEq, Eq)]
pub struct Observed {
    pub kind: String,
    pub subject: String,
    pub schema_version: i16,
    pub generation: i64,
    pub completeness: String,
    pub continuity: String,
    pub payload: String,
}

#[derive(Deserialize)]
pub struct Failure {
    pub code: String,
    pub class: String,
    pub message: String,
}

pub fn observed(result: &crate::collection::CollectResult) -> Vec<Observed> {
    result
        .output()
        .observations()
        .iter()
        .map(|envelope| Observed {
            kind: envelope.observation_kind.as_str().to_owned(),
            subject: envelope.subject_key.clone(),
            schema_version: envelope.schema_version,
            generation: envelope.contract_generation,
            completeness: envelope.completeness.as_str().to_owned(),
            continuity: serde_json::to_value(envelope.continuity)
                .ok()
                .and_then(|value| value.as_str().map(str::to_owned))
                .expect("continuity name"),
            payload: envelope.payload.clone(),
        })
        .collect()
}

pub fn check_collect(
    row: &Collect,
    got: Result<crate::collection::CollectResult, crate::collecterr::CollectError>,
) {
    let name = format!("{} {}", row.job, row.case);
    match (&row.error, got) {
        (Some(want), Err(error)) => {
            assert_eq!(error.code().as_str(), want.code, "{name}");
            assert_eq!(error.class().as_str(), want.class, "{name}");
            let text = error.to_string();
            let head = text.split(": ").next().unwrap_or_default();
            assert!(
                want.message.contains(head),
                "{name}: {text} / {}",
                want.message
            );
        }
        (None, Ok(result)) => {
            assert_eq!(Some(observed(&result)), row.envelopes, "{name}");
        }
        (want, got) => panic!("{name}: want error {}, got {got:?}", want.is_some()),
    }
}
