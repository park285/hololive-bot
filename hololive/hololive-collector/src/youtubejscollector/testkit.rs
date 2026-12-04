use std::collections::BTreeMap;
use std::future::{Future, ready};

use hololive_shared::contracts::sourceobservation::{
    CollectionErrorCode, FailureClass, LIVE_SNAPSHOT_QUERY_CONTRACT_GENERATION, LeaseProof,
    ObservationKind as Kind, VIDEO_LIFECYCLE_CONTRACT_GENERATION,
    VIDEO_LIST_PUBLICATION_CONTRACT_GENERATION,
};
use hololive_shared::rfc3339::Timestamp;
use serde::Deserialize;

use crate::collecterr::CollectError;
use crate::collection::{ContractSnapshot, JobKind, RunInput, RunPlan, TargetSnapshot};
use crate::testkit::Collect;
use crate::youtubejs::{
    ChannelLiveCheckRequest, ChannelLiveCheckResult, ChannelRequest, ChannelResult,
    CommunityRequest, CommunityResult, VideoLiveCheckRequest, VideoLiveCheckResult, decode_success,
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
}

pub fn rows() -> impl Iterator<Item = Row> {
    GOLDEN
        .lines()
        .map(|line| serde_json::from_str(line).expect("golden row"))
}

fn generation(kind: Kind, live: i64) -> i64 {
    match kind {
        Kind::VideoLiveCheck => VIDEO_LIFECYCLE_CONTRACT_GENERATION,
        Kind::VideoList => VIDEO_LIST_PUBLICATION_CONTRACT_GENERATION,
        Kind::LiveSnapshot if live != 0 => live,
        Kind::LiveSnapshot => LIVE_SNAPSHOT_QUERY_CONTRACT_GENERATION,
        _ => 1,
    }
}

pub fn input(job: JobKind, subject: &str, live: i64, disabled: &[String]) -> RunInput {
    let contract = job.contract();
    let values = contract
        .emissions()
        .iter()
        .map(|&kind| (kind, generation(kind, live)))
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
    fn answer<T: crate::youtubejs::Success>(&self) -> Result<T, CollectError> {
        self.fail.as_ref().map_or_else(
            || decode_success(self.body.as_bytes()),
            |fail| Err(failure(fail)),
        )
    }
}

impl CommunityClient for Fake {
    fn fetch_community(
        &self,
        _: &CommunityRequest,
    ) -> impl Future<Output = Result<CommunityResult, CollectError>> + Send {
        ready(self.answer())
    }
}

impl ChannelClient for Fake {
    fn fetch_channel(
        &self,
        _: &ChannelRequest,
    ) -> impl Future<Output = Result<ChannelResult, CollectError>> + Send {
        ready(self.answer())
    }
}

impl ChannelLiveCheckClient for Fake {
    fn fetch_channel_live_check(
        &self,
        _: &ChannelLiveCheckRequest,
    ) -> impl Future<Output = Result<ChannelLiveCheckResult, CollectError>> + Send {
        ready(self.answer())
    }
}

impl VideoLiveCheckClient for Fake {
    fn fetch_video_live_check(
        &self,
        _: &VideoLiveCheckRequest,
    ) -> impl Future<Output = Result<VideoLiveCheckResult, CollectError>> + Send {
        ready(self.answer())
    }
}
