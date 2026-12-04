use std::collections::BTreeMap;
use std::future::{Future, ready};
use std::num::NonZeroU64;
use std::sync::Mutex;

use hololive_shared::contracts::sourceobservation::{
    CollectionErrorCode, FailureClass, LIVE_SNAPSHOT_QUERY_CONTRACT_GENERATION, LeaseProof,
    ObservationKind as Kind, VIDEO_LIFECYCLE_CONTRACT_GENERATION,
    VIDEO_LIST_PUBLICATION_CONTRACT_GENERATION,
};
use hololive_shared::rfc3339::Timestamp;
use serde::Deserialize;
use serde_json::{Map, Value};

use crate::collecterr::CollectError;
use crate::collection::{ContractSnapshot, JobKind, RunInput, RunPlan, TargetSnapshot};
use crate::testkit::Collect;
use crate::youtubejs::{
    ChannelLiveCheckRequest, ChannelLiveCheckResult, ChannelRequest, ChannelResult,
    CommunityRequest, CommunityResult, Endpoint, VideoLiveCheckRequest, VideoLiveCheckResult,
    decode_success,
};
use crate::youtubejscollector::{
    ChannelClient, ChannelLiveCheckClient, CommunityClient, VideoLiveCheckClient,
};

pub type Observed = BTreeMap<String, String>;

pub const GOLDEN: &str = include_str!("testdata/go.jsonl");
pub const SLOT: &str = "2026-08-14T01:00:00Z";

#[derive(Clone, Debug, Deserialize)]
pub struct Fail {
    pub code: String,
    pub class: String,
}

#[derive(Deserialize)]
pub struct Row {
    #[serde(flatten)]
    pub collect: Collect,
    pub subject: String,
    #[serde(default)]
    pub live_generation: i64,
    pub disabled: Option<Vec<String>>,
    pub fail: Option<Fail>,
    pub observed: Option<Vec<Observed>>,
    pub requests: Vec<Value>,
}

pub fn rows() -> impl Iterator<Item = Row> {
    GOLDEN
        .lines()
        .map(|line| serde_json::from_str(line).expect("golden row"))
}

#[derive(Clone, Copy, Default)]
pub struct Generations {
    pub live: i64,
    pub video_list: i64,
}

impl Generations {
    const fn of(self, kind: Kind) -> i64 {
        match kind {
            Kind::VideoLiveCheck => VIDEO_LIFECYCLE_CONTRACT_GENERATION,
            Kind::VideoList if self.video_list != 0 => self.video_list,
            Kind::VideoList => VIDEO_LIST_PUBLICATION_CONTRACT_GENERATION,
            Kind::LiveSnapshot if self.live != 0 => self.live,
            Kind::LiveSnapshot => LIVE_SNAPSHOT_QUERY_CONTRACT_GENERATION,
            _ => 1,
        }
    }
}

pub fn input(job: JobKind, subject: &str, live: i64, disabled: &[String]) -> RunInput {
    let generations = Generations {
        live,
        video_list: 0,
    };
    input_with(job, subject, generations, disabled)
}

pub fn input_with(
    job: JobKind,
    subject: &str,
    generations: Generations,
    disabled: &[String],
) -> RunInput {
    let contract = job.contract();
    let values = contract
        .emissions()
        .iter()
        .map(|&kind| (kind, generations.of(kind)))
        .collect();
    let enabled: BTreeMap<Kind, bool> = contract
        .requested_kinds()
        .iter()
        .map(|&kind| (kind, !disabled.iter().any(|name| name == kind.as_str())))
        .collect();
    RunInput::new(RunPlan {
        job,
        subject: subject.to_owned(),
        lease: LeaseProof {
            job_key: format!("collector:youtubejs:{}:{subject}", job.as_str()),
            collection_job_kind: job.as_str().to_owned(),
            owner_instance: "collector-a".to_owned(),
            fence_epoch: 1,
            projection_generation: 1,
            scheduled_for: Timestamp::parse(SLOT).expect("slot"),
        },
        contracts: ContractSnapshot::new(contract.emissions(), &values).expect("contracts"),
        targets: TargetSnapshot::exact(1, subject, contract.requested_kinds(), &enabled)
            .expect("targets"),
        max_pages: 1,
        max_success_response_bytes: 1 << 20,
    })
    .expect("run input")
}

pub struct Fake {
    pub body: String,
    pub fail: Option<Fail>,
    pub requests: Mutex<Vec<Value>>,
}

const REQUEST_FIELDS: [&str; 7] = [
    "channel_id",
    "video_id",
    "kind",
    "max_results",
    "max_pages",
    "max_success_response_bytes",
    "scheduled_for",
];

pub fn wire<E: Endpoint>(request: &E) -> Value {
    let limit = request.requested_limit().map_or(0, NonZeroU64::get);
    let Value::Object(encoded) = serde_json::from_slice(&request.encode(limit)).expect("wire")
    else {
        panic!("wire request is not an object");
    };
    let mut fields: Map<String, Value> = encoded
        .into_iter()
        .filter(|(key, _)| REQUEST_FIELDS.contains(&key.as_str()))
        .collect();
    let path = E::PATH.strip_prefix("/v1/").expect("path");
    fields.insert("path".to_owned(), Value::from(path));
    Value::Object(fields)
}

fn failure(fail: &Fail) -> CollectError {
    let code = CollectionErrorCode::ALL
        .into_iter()
        .find(|code| code.as_str() == fail.code)
        .expect("code");
    let class = FailureClass::ALL
        .into_iter()
        .find(|class| class.as_str() == fail.class)
        .expect("class");
    CollectError::new(code, class, "fake helper failure")
}

impl Fake {
    fn answer<E: Endpoint>(&self, request: &E) -> Result<E::Success, CollectError> {
        self.requests.lock().expect("requests").push(wire(request));
        self.fail.as_ref().map_or_else(
            || decode_success(self.body.as_bytes()),
            |fail| Err(failure(fail)),
        )
    }
}

impl CommunityClient for &Fake {
    fn fetch_community(
        &self,
        request: &CommunityRequest,
    ) -> impl Future<Output = Result<CommunityResult, CollectError>> + Send {
        ready(self.answer(request))
    }
}

impl ChannelClient for &Fake {
    fn fetch_channel(
        &self,
        request: &ChannelRequest,
    ) -> impl Future<Output = Result<ChannelResult, CollectError>> + Send {
        ready(self.answer(request))
    }
}

impl ChannelLiveCheckClient for &Fake {
    fn fetch_channel_live_check(
        &self,
        request: &ChannelLiveCheckRequest,
    ) -> impl Future<Output = Result<ChannelLiveCheckResult, CollectError>> + Send {
        ready(self.answer(request))
    }
}

impl VideoLiveCheckClient for &Fake {
    fn fetch_video_live_check(
        &self,
        request: &VideoLiveCheckRequest,
    ) -> impl Future<Output = Result<VideoLiveCheckResult, CollectError>> + Send {
        ready(self.answer(request))
    }
}
