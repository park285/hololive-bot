use std::collections::{BTreeMap, HashSet};
use std::future::Future;
use std::time::{Duration, SystemTime};

use hololive_db::postgres::Tx;
use hololive_model::contracts::sourceobservation::ObservationKind;

use super::normalize::validate_counts;
use super::{
    Error, Invalid, MAX_INPUT_CHANNEL_COUNT, MAX_INPUT_LIVE_CHECK_VIDEO_COUNT, Projection,
    TargetReason, TargetSpec,
};

const MAX_LIVE_FRESHNESS_BUDGET: Duration = Duration::from_mins(5);
const LIVE_FRESHNESS_BUDGET_SLACK: Duration = Duration::from_secs(30);
const LIVE_CHECK_VIDEO_REASON: &str = "live_session_check";
const TIME_FINALIZATION_REASON: &str = "archive_time_finalization";
const TIME_FINALIZATION_PRIORITY: i16 = 18;
const GLOBAL_SCHEDULE_SUBJECT: &str = "global:hololive-schedule";
const UNRESOLVABLE_FIRST_STEP: Duration = Duration::from_mins(10);
const UNRESOLVABLE_SECOND_STEP: Duration = Duration::from_hours(1);
const UNRESOLVABLE_THIRD_STEP: Duration = Duration::from_hours(24);
const NOTIFICATION_KINDS: [ObservationKind; 3] = [
    ObservationKind::CommunityPage,
    ObservationKind::VideoList,
    ObservationKind::ShortsList,
];
const OPERATIONAL_KINDS: [ObservationKind; 4] = [
    ObservationKind::LiveSnapshot,
    ObservationKind::ChannelLiveCheck,
    ObservationKind::ChannelProfile,
    ObservationKind::ChannelPhoto,
];

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Schedule {
    pub priority: i16,
    pub poll_interval: Duration,
    pub enabled: bool,
}

pub type Schedules = BTreeMap<ObservationKind, Schedule>;

pub fn default_policy_schedules() -> Schedules {
    let schedule = |priority, poll_interval| Schedule {
        priority,
        poll_interval,
        enabled: true,
    };
    let live = schedule(20, Duration::from_mins(2));
    Schedules::from([
        (
            ObservationKind::CommunityPage,
            schedule(40, Duration::from_mins(2)),
        ),
        (
            ObservationKind::VideoList,
            schedule(50, Duration::from_mins(5)),
        ),
        (
            ObservationKind::ShortsList,
            schedule(50, Duration::from_mins(5)),
        ),
        (ObservationKind::LiveSnapshot, live),
        (ObservationKind::ChannelLiveCheck, live),
        (ObservationKind::VideoLiveCheck, live),
        (
            ObservationKind::ChannelProfile,
            schedule(80, Duration::from_hours(6)),
        ),
        (
            ObservationKind::ChannelPhoto,
            schedule(80, Duration::from_hours(6)),
        ),
        (
            ObservationKind::Schedule,
            schedule(30, Duration::from_mins(5)),
        ),
    ])
}

pub fn live_freshness_budget(live_poll_interval: Duration) -> Duration {
    MAX_LIVE_FRESHNESS_BUDGET.min(
        live_poll_interval
            .saturating_mul(2)
            .saturating_add(LIVE_FRESHNESS_BUDGET_SLACK),
    )
}

#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct PolicyInputs {
    pub notification_channel_ids: Vec<String>,
    pub operational_channel_ids: Vec<String>,
    pub live_check_videos: Vec<LiveCheckVideo>,
    pub time_finalization_videos: Vec<TimeFinalizationVideo>,
}

#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct LiveCheckVideo {
    pub video_id: String,
    pub channel_id: String,
    pub is_upcoming: bool,
    pub not_before: Option<SystemTime>,
    pub unresolvable_for: Duration,
}

#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct TimeFinalizationVideo {
    pub video_id: String,
    pub channel_id: String,
    pub not_before: Option<SystemTime>,
}

#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct LiveCheckVideoQuery {
    pub operational_channel_ids: Vec<String>,
    pub freshness_budget: Duration,
}

pub trait Builder: Sync {
    fn build(
        &self,
        tx: &Tx<'_>,
        now: SystemTime,
    ) -> impl Future<Output = Result<Projection, Error>> + Send;
}

pub trait InputReader: Sync {
    fn notification_channel_ids(
        &self,
        tx: &Tx<'_>,
    ) -> impl Future<Output = Result<Vec<String>, Error>> + Send;

    fn operational_channel_ids(
        &self,
        tx: &Tx<'_>,
    ) -> impl Future<Output = Result<Vec<String>, Error>> + Send;

    fn live_check_videos(
        &self,
        tx: &Tx<'_>,
        query: &LiveCheckVideoQuery,
    ) -> impl Future<Output = Result<Vec<LiveCheckVideo>, Error>> + Send;

    fn time_finalization_videos(
        &self,
        tx: &Tx<'_>,
    ) -> impl Future<Output = Result<Vec<TimeFinalizationVideo>, Error>> + Send;
}

#[derive(Clone, Debug)]
pub struct PolicyBuilder<R> {
    pub reader: R,
    pub schedules: Schedules,
}

impl<R: InputReader> Builder for PolicyBuilder<R> {
    async fn build(&self, tx: &Tx<'_>, _: SystemTime) -> Result<Projection, Error> {
        let live = self
            .schedules
            .get(&ObservationKind::LiveSnapshot)
            .ok_or(Invalid::ScheduleMissing(ObservationKind::LiveSnapshot))?;
        let reader = &self.reader;
        let notification_channel_ids = reader
            .notification_channel_ids(tx)
            .await
            .map_err(Error::input("load notification channels"))?;
        let operational_channel_ids = reader
            .operational_channel_ids(tx)
            .await
            .map_err(Error::input("load operational channels"))?;
        let query = LiveCheckVideoQuery {
            operational_channel_ids,
            freshness_budget: live_freshness_budget(live.poll_interval),
        };
        let live_check_videos = reader
            .live_check_videos(tx, &query)
            .await
            .map_err(Error::input("load live check videos"))?;
        let time_finalization_videos = reader
            .time_finalization_videos(tx)
            .await
            .map_err(Error::input("load time finalization videos"))?;
        let inputs = PolicyInputs {
            notification_channel_ids,
            operational_channel_ids: query.operational_channel_ids,
            live_check_videos,
            time_finalization_videos,
        };
        build_policy_targets(&inputs, &self.schedules)
    }
}

pub fn build_policy_targets(
    inputs: &PolicyInputs,
    schedules: &Schedules,
) -> Result<Projection, Error> {
    if inputs.notification_channel_ids.len() > MAX_INPUT_CHANNEL_COUNT
        || inputs.operational_channel_ids.len() > MAX_INPUT_CHANNEL_COUNT
    {
        return Err(Invalid::InputChannelCount.into());
    }
    if inputs.live_check_videos.len() > MAX_INPUT_LIVE_CHECK_VIDEO_COUNT {
        return Err(Invalid::LiveCheckVideoCount.into());
    }
    let mut builder = PolicyTargets {
        schedules,
        projection: Projection::default(),
    };
    builder.group(
        &inputs.notification_channel_ids,
        &NOTIFICATION_KINDS,
        "notification_target",
    )?;
    builder.group(
        &inputs.operational_channel_ids,
        &OPERATIONAL_KINDS,
        "operational_roster",
    )?;
    builder.live_check_videos(&inputs.live_check_videos, &inputs.operational_channel_ids)?;
    builder
        .time_finalization_videos(&inputs.time_finalization_videos, &inputs.live_check_videos)?;
    builder.target(
        GLOBAL_SCHEDULE_SUBJECT,
        ObservationKind::Schedule,
        "fixed_global",
        GLOBAL_SCHEDULE_SUBJECT,
    )?;
    let projection = builder.projection;
    validate_counts(projection.targets.len(), projection.reasons.len())?;
    Ok(projection)
}

pub fn unresolvable_poll_interval(base: Duration, unresolved_for: Duration) -> Duration {
    if unresolved_for < UNRESOLVABLE_FIRST_STEP {
        base
    } else if unresolved_for < UNRESOLVABLE_SECOND_STEP {
        base.saturating_mul(5)
    } else if unresolved_for < UNRESOLVABLE_THIRD_STEP {
        base.saturating_mul(15)
    } else {
        base.saturating_mul(30)
    }
}

struct PolicyTargets<'a> {
    schedules: &'a Schedules,
    projection: Projection,
}

impl PolicyTargets<'_> {
    fn group(
        &mut self,
        subjects: &[String],
        kinds: &[ObservationKind],
        reason_kind: &'static str,
    ) -> Result<(), Invalid> {
        for raw in subjects {
            let subject = raw.trim();
            if subject.is_empty() {
                return Err(Invalid::EmptySubject(reason_kind));
            }
            for kind in kinds {
                self.target(subject, *kind, reason_kind, subject)?;
            }
        }
        Ok(())
    }

    fn live_check_videos(
        &mut self,
        videos: &[LiveCheckVideo],
        roster: &[String],
    ) -> Result<(), Invalid> {
        let roster: HashSet<&str> = roster.iter().map(|channel| channel.trim()).collect();
        for video in videos {
            let (video_id, channel_id) = (video.video_id.trim(), video.channel_id.trim());
            if video_id.is_empty() || channel_id.is_empty() {
                return Err(Invalid::LiveCheckIdentity);
            }
            if !roster.contains(channel_id) {
                return Err(Invalid::OutsideRoster(video_id.to_owned()));
            }
            let target = self.target(
                video_id,
                ObservationKind::VideoLiveCheck,
                LIVE_CHECK_VIDEO_REASON,
                channel_id,
            )?;
            target.not_before = video.not_before;
            if video.is_upcoming {
                target.priority = target.priority.saturating_sub(1).max(0);
                target.poll_interval =
                    unresolvable_poll_interval(target.poll_interval, video.unresolvable_for);
            }
        }
        Ok(())
    }

    fn time_finalization_videos(
        &mut self,
        videos: &[TimeFinalizationVideo],
        live: &[LiveCheckVideo],
    ) -> Result<(), Invalid> {
        let live: HashSet<&str> = live.iter().map(|video| video.video_id.trim()).collect();
        for video in videos {
            let (video_id, channel_id) = (video.video_id.trim(), video.channel_id.trim());
            if video_id.is_empty() || channel_id.is_empty() {
                return Err(Invalid::TimeFinalizationIdentity);
            }
            if live.contains(video_id) {
                continue;
            }
            let target = self.target(
                video_id,
                ObservationKind::VideoLiveCheck,
                TIME_FINALIZATION_REASON,
                channel_id,
            )?;
            target.priority = TIME_FINALIZATION_PRIORITY;
            target.not_before = video.not_before;
        }
        Ok(())
    }

    fn target(
        &mut self,
        subject: &str,
        kind: ObservationKind,
        reason_kind: &str,
        reason_key: &str,
    ) -> Result<&mut TargetSpec, Invalid> {
        let schedule = self
            .schedules
            .get(&kind)
            .ok_or(Invalid::ScheduleMissing(kind))?;
        self.projection.reasons.push(TargetReason {
            subject_key: subject.to_owned(),
            kind,
            reason_kind: reason_kind.to_owned(),
            reason_key: reason_key.to_owned(),
        });
        self.projection.targets.push(TargetSpec {
            subject_key: subject.to_owned(),
            kind,
            priority: schedule.priority,
            poll_interval: schedule.poll_interval,
            enabled: schedule.enabled,
            not_before: None,
        });
        Ok(self
            .projection
            .targets
            .last_mut()
            .expect("a target was just pushed"))
    }
}
