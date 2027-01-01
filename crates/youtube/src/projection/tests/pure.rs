use crate::projection::limits::MAX_TARGET_COUNT;
use crate::projection::model::Projection;
use crate::projection::model::TargetReason;
use crate::projection::model::TargetSpec;
use std::assert_matches;
use std::time::{Duration, SystemTime, UNIX_EPOCH};

use hololive_model::contracts::sourceobservation::ObservationKind;

use super::super::normalize::{hash_reasons, hash_targets, normalize};
use super::super::policy::{PolicyInputs, build_policy_targets, unresolvable_poll_interval};
use super::super::{
    Error, Invalid, LiveCheckVideo, MAX_INPUT_LIVE_CHECK_VIDEO_COUNT, TimeFinalizationVideo,
    default_policy_schedules, live_freshness_budget,
};

use super::support::{projection_now, target};

const OPERATIONAL: &str = "UC_OPS";
type ReasonView<'a> = (&'a str, &'a str, &'a str);

fn disabled(mut spec: TargetSpec) -> TargetSpec {
    spec.enabled = false;
    spec
}

fn video(id: &str, upcoming: bool, unresolvable_for: Duration) -> LiveCheckVideo {
    LiveCheckVideo {
        video_id: id.to_owned(),
        channel_id: OPERATIONAL.to_owned(),
        is_upcoming: upcoming,
        not_before: None,
        unresolvable_for,
    }
}

fn operational(videos: Vec<LiveCheckVideo>) -> PolicyInputs {
    PolicyInputs {
        operational_channel_ids: vec![OPERATIONAL.to_owned()],
        live_check_videos: videos,
        ..PolicyInputs::default()
    }
}

fn video_targets(projection: &Projection) -> Vec<&TargetSpec> {
    projection
        .targets
        .iter()
        .filter(|target| target.kind == ObservationKind::VideoLiveCheck)
        .collect()
}

fn find<'a>(targets: &[&'a TargetSpec], subject: &str) -> &'a TargetSpec {
    targets
        .iter()
        .find(|target| target.subject_key == subject)
        .copied()
        .expect("target exists")
}

#[test]
fn unresolvable_poll_interval_steps() {
    let base = Duration::from_mins(2);
    for (unresolved, want) in [
        (0, 2),
        (10 * 60 - 1, 2),
        (10 * 60, 10),
        (3600 - 1, 10),
        (3600, 30),
        (86_400 - 1, 30),
        (86_400, 60),
        (256 * 86_400, 60),
    ] {
        assert_eq!(
            unresolvable_poll_interval(base, Duration::from_secs(unresolved)),
            Duration::from_mins(want),
            "unresolved for {unresolved}s"
        );
    }
}

#[test]
fn only_unresolvable_upcoming_video_checks_slow_down() {
    let not_before = UNIX_EPOCH + Duration::from_hours(497_625);
    let mut old = video("vid-upcoming-old", true, Duration::from_hours(2));
    old.not_before = Some(not_before);
    let projection = build_policy_targets(
        &operational(vec![
            video("vid-live", false, Duration::from_hours(2)),
            video("vid-upcoming-fresh", true, Duration::from_mins(1)),
            old,
        ]),
        &default_policy_schedules(),
    )
    .expect("policy targets");
    let videos = video_targets(&projection);
    let live = find(&videos, "vid-live");
    assert_eq!(
        (live.poll_interval, live.priority),
        (Duration::from_mins(2), 20)
    );
    let fresh = find(&videos, "vid-upcoming-fresh");
    assert_eq!(
        (fresh.poll_interval, fresh.priority),
        (Duration::from_mins(2), 19)
    );
    let old = find(&videos, "vid-upcoming-old");
    assert_eq!(
        (old.poll_interval, old.priority),
        (Duration::from_mins(30), 19)
    );
    assert_eq!(old.not_before, Some(not_before));
    assert!(old.enabled);
}

#[test]
fn time_finalization_targets_have_independent_input_budget() {
    let mut inputs = operational(
        (0..MAX_INPUT_LIVE_CHECK_VIDEO_COUNT)
            .map(|index| video(&format!("live-{index}"), index % 2 == 0, Duration::ZERO))
            .collect(),
    );
    inputs.time_finalization_videos = (0..MAX_TARGET_COUNT - MAX_INPUT_LIVE_CHECK_VIDEO_COUNT - 5)
        .map(|index| TimeFinalizationVideo {
            video_id: format!("ended-{index}"),
            channel_id: "outside-roster".to_owned(),
            not_before: Some(projection_now()),
        })
        .collect();
    let projection = build_policy_targets(&inputs, &default_policy_schedules()).expect("at limit");
    assert_eq!(projection.targets.len(), MAX_TARGET_COUNT);
    normalize(projection).expect("normalizes at limit");
    inputs.time_finalization_videos.push(TimeFinalizationVideo {
        video_id: "one-too-many".to_owned(),
        channel_id: "outside-roster".to_owned(),
        not_before: None,
    });
    let error = build_policy_targets(&inputs, &default_policy_schedules()).expect_err("overflow");
    assert_matches!(error, Error::Invalid(Invalid::TargetCount), "{error:?}");
}

fn finalization(video_id: &str, channel_id: &str, not_before: SystemTime) -> TimeFinalizationVideo {
    TimeFinalizationVideo {
        video_id: video_id.to_owned(),
        channel_id: channel_id.to_owned(),
        not_before: Some(not_before),
    }
}

fn finalization_inputs() -> PolicyInputs {
    let mut inputs = operational(vec![
        video("live", false, Duration::ZERO),
        video("upcoming", true, Duration::ZERO),
    ]);
    inputs.time_finalization_videos = vec![
        finalization("live", OPERATIONAL, projection_now()),
        finalization("upcoming", OPERATIONAL, projection_now()),
        finalization("ended", "outside-roster", projection_now()),
    ];
    inputs
}

fn archive_reasons(reasons: &[TargetReason]) -> Vec<&TargetReason> {
    reasons
        .iter()
        .filter(|reason| reason.reason_kind == "archive_time_finalization")
        .collect()
}

#[test]
fn time_finalization_defers_to_live_and_upcoming() {
    let mut inputs = finalization_inputs();
    let schedules = default_policy_schedules();
    let normalized =
        normalize(build_policy_targets(&inputs, &schedules).expect("build")).expect("normalize");
    let videos: Vec<&TargetSpec> = normalized
        .targets
        .iter()
        .filter(|t| t.kind == ObservationKind::VideoLiveCheck)
        .collect();
    assert!(
        videos
            .iter()
            .all(|target| target.poll_interval == Duration::from_mins(2))
    );
    let view = |subject| {
        let found = find(&videos, subject);
        (found.priority, found.not_before)
    };
    assert_eq!(view("live"), (20, None));
    assert_eq!(view("upcoming"), (19, None));
    assert_eq!(view("ended"), (18, Some(projection_now())));
    let expected = TargetReason {
        subject_key: "ended".to_owned(),
        kind: ObservationKind::VideoLiveCheck,
        reason_kind: "archive_time_finalization".to_owned(),
        reason_key: "outside-roster".to_owned(),
    };
    assert_eq!(archive_reasons(&normalized.reasons), [&expected]);
    inputs.time_finalization_videos[2].not_before =
        Some(projection_now() + Duration::from_hours(24));
    let moved =
        normalize(build_policy_targets(&inputs, &schedules).expect("build")).expect("normalize");
    assert_eq!(moved.sha256, normalized.sha256);
}

#[test]
fn normalize_is_order_independent() {
    let left = vec![
        target(
            "channel:b",
            ObservationKind::VideoList,
            10,
            Duration::from_mins(1),
        ),
        disabled(target(
            "channel:a",
            ObservationKind::CommunityPage,
            20,
            Duration::from_mins(2),
        )),
    ];
    let right = vec![left[1].clone(), left[0].clone()];
    let hash = |targets| {
        normalize(Projection {
            targets,
            reasons: Vec::new(),
        })
        .expect("normalize")
        .sha256
    };
    assert_eq!(hash(left), hash(right));
}

#[test]
fn projection_hash_matches_go_encoding() {
    let hash = |targets: Vec<TargetSpec>| hash_targets(&targets).expect("hash");
    assert_eq!(
        hash(Vec::new()),
        "4f53cda18c2baa0c0354bb5f9a3ecbe5ed12ab4d8e11ba873c2f11161202b945"
    );
    assert_eq!(
        hash(vec![target(
            "UC_A",
            ObservationKind::LiveSnapshot,
            20,
            Duration::from_mins(2)
        )]),
        "df999fb1699b0eebb9800170338e5b3d78327fa029f1f72f87ccc20e0670f4e4"
    );
    assert_eq!(
        hash(vec![
            disabled(target(
                "x<>&\u{2028}\"\\\n\t\u{1}\u{7f}한글",
                ObservationKind::VideoList,
                0,
                Duration::from_secs(1)
            )),
            target(
                "UC_B",
                ObservationKind::ChannelPhoto,
                100,
                Duration::from_hours(24)
            ),
        ]),
        "463bafc645750d8efa1731c760f5f998d6bf01be69db3dd0a21f5f8af8b7d903"
    );
}

#[test]
fn reasons_hash_matches_go_length_prefixed_encoding() {
    let hex = |bytes: [u8; 32]| hololive_shared::hex::hex(&bytes);
    assert_eq!(
        hex(hash_reasons(&[])),
        "e3b0c44298fc1c149afbf4c8996fb92427ae41e4649b934ca495991b7852b855"
    );
    let reason = TargetReason {
        subject_key: "UC_A".to_owned(),
        kind: ObservationKind::LiveSnapshot,
        reason_kind: "operational_roster".to_owned(),
        reason_key: "UC_A".to_owned(),
    };
    assert_eq!(
        hex(hash_reasons(&[reason])),
        "0c4eb40db9b086893da8a201be98c3a6da800d5e1688f647d533ebd88e686202"
    );
}

#[test]
fn normalize_trims_deduplicates_and_sorts() {
    let a = target(
        "  channel:a ",
        ObservationKind::VideoList,
        10,
        Duration::from_mins(1),
    );
    let reason = |key: &str| TargetReason {
        subject_key: " channel:a".to_owned(),
        kind: ObservationKind::VideoList,
        reason_kind: " notification_target ".to_owned(),
        reason_key: key.to_owned(),
    };
    let normalized = normalize(Projection {
        targets: vec![
            target(
                "channel:b",
                ObservationKind::CommunityPage,
                10,
                Duration::from_mins(1),
            ),
            a.clone(),
            a,
        ],
        reasons: vec![reason("room:b"), reason(" room:a"), reason("room:b")],
    })
    .expect("normalize");
    let subjects: Vec<&str> = normalized
        .targets
        .iter()
        .map(|t| t.subject_key.as_str())
        .collect();
    assert_eq!(subjects, ["channel:a", "channel:b"]);
    let keys: Vec<&str> = normalized
        .reasons
        .iter()
        .map(|r| r.reason_key.as_str())
        .collect();
    assert_eq!(keys, ["room:a", "room:b"]);
    assert!(
        normalized
            .reasons
            .iter()
            .all(|r| r.subject_key == "channel:a" && r.reason_kind == "notification_target")
    );
}

fn valid_target() -> TargetSpec {
    target(
        "channel:a",
        ObservationKind::CommunityPage,
        50,
        Duration::from_mins(1),
    )
}

fn changed(change: fn(&mut TargetSpec)) -> Vec<TargetSpec> {
    let mut spec = valid_target();
    change(&mut spec);
    vec![spec]
}

#[test]
fn normalize_rejects_out_of_bounds_and_conflicting_targets() {
    let mut conflict = valid_target();
    conflict.priority = 51;
    for (targets, want) in [
        (vec![valid_target(), conflict], "conflict"),
        (changed(|t| t.subject_key = " ".to_owned()), "subject"),
        (changed(|t| t.subject_key = "s".repeat(257)), "subject"),
        (changed(|t| t.priority = 101), "priority"),
        (changed(|t| t.priority = -1), "priority"),
        (
            changed(|t| t.poll_interval = Duration::from_millis(999)),
            "interval",
        ),
        (
            changed(|t| t.poll_interval = Duration::from_hours(24) + Duration::from_millis(1)),
            "interval",
        ),
        (
            changed(|t| t.poll_interval = Duration::from_micros(1_000_500)),
            "interval",
        ),
        (vec![valid_target(); MAX_TARGET_COUNT + 1], "count"),
    ] {
        let error = normalize(Projection {
            targets,
            reasons: Vec::new(),
        })
        .expect_err(want);
        assert!(error.is_invalid(), "{want}: {error:?}");
    }
}

#[test]
fn normalize_rejects_reasons_without_target() {
    let dangling = TargetReason {
        subject_key: "channel:other".to_owned(),
        kind: ObservationKind::CommunityPage,
        reason_kind: "notification_target".to_owned(),
        reason_key: "room".to_owned(),
    };
    let error = normalize(Projection {
        targets: vec![valid_target()],
        reasons: vec![dangling],
    })
    .expect_err("dangling");
    assert_matches!(error, Error::Invalid(Invalid::ReasonTarget(0)), "{error:?}");
}

#[test]
fn policy_targets_maintain_source_mapping() {
    let schedules = default_policy_schedules();
    let mut inputs = operational(vec![LiveCheckVideo {
        video_id: "video-stale".to_owned(),
        channel_id: "channel:ops".to_owned(),
        ..LiveCheckVideo::default()
    }]);
    inputs.operational_channel_ids = vec!["channel:ops".to_owned()];
    inputs.notification_channel_ids = vec!["channel:notify".to_owned()];
    let projection = build_policy_targets(&inputs, &schedules).expect("build");
    let mut keys: Vec<String> = projection
        .targets
        .iter()
        .map(|t| format!("{}/{}", t.subject_key, t.kind.as_str()))
        .collect();
    keys.sort();
    assert_eq!(
        keys,
        [
            "channel:notify/community_page",
            "channel:notify/shorts_list",
            "channel:notify/video_list",
            "channel:ops/channel_live_check",
            "channel:ops/channel_photo",
            "channel:ops/channel_profile",
            "channel:ops/live_snapshot",
            "global:hololive-schedule/schedule_snapshot",
            "video-stale/video_live_check",
        ]
    );
    let video_reasons: Vec<ReasonView<'_>> = projection
        .reasons
        .iter()
        .filter(|r| r.kind == ObservationKind::VideoLiveCheck)
        .map(|r| {
            (
                r.subject_key.as_str(),
                r.reason_kind.as_str(),
                r.reason_key.as_str(),
            )
        })
        .collect();
    assert_eq!(
        video_reasons,
        [("video-stale", "live_session_check", "channel:ops")]
    );
}

#[test]
fn default_live_checks_share_live_snapshot_cadence() {
    let projection = build_policy_targets(
        &operational(vec![video("vid-stale", false, Duration::ZERO)]),
        &default_policy_schedules(),
    )
    .expect("build");
    let by_kind = |kind| {
        projection
            .targets
            .iter()
            .find(|t| t.kind == kind)
            .expect("kind present")
    };
    let live = by_kind(ObservationKind::LiveSnapshot);
    assert_eq!(
        (live.poll_interval, live.priority, live.enabled),
        (Duration::from_mins(2), 20, true)
    );
    for kind in [
        ObservationKind::ChannelLiveCheck,
        ObservationKind::VideoLiveCheck,
    ] {
        let got = by_kind(kind);
        assert_eq!(
            (got.poll_interval, got.priority, got.enabled),
            (live.poll_interval, live.priority, live.enabled)
        );
    }
    assert_eq!(
        by_kind(ObservationKind::VideoLiveCheck).subject_key,
        "vid-stale"
    );
}

#[test]
fn live_freshness_budget_matches_live_query_bound() {
    for (poll, want) in [(120, 270), (135, 300), (600, 300), (1, 32)] {
        assert_eq!(
            live_freshness_budget(Duration::from_secs(poll)),
            Duration::from_secs(want)
        );
    }
}

#[test]
fn policy_targets_reject_invalid_live_check_videos() {
    let overflow: Vec<LiveCheckVideo> = (0..=MAX_INPUT_LIVE_CHECK_VIDEO_COUNT)
        .map(|index| video(&format!("vid-{index}"), false, Duration::ZERO))
        .collect();
    let mut outside = video("vid-a", false, Duration::ZERO);
    outside.channel_id = "UC_OTHER".to_owned();
    let mut empty_channel = video("vid-a", false, Duration::ZERO);
    empty_channel.channel_id = String::new();
    for videos in [
        vec![outside],
        vec![video(" ", false, Duration::ZERO)],
        vec![empty_channel],
        overflow.clone(),
    ] {
        let error = build_policy_targets(&operational(videos), &default_policy_schedules())
            .expect_err("invalid");
        assert!(error.is_invalid(), "{error:?}");
    }
    let at_limit = overflow[..MAX_INPUT_LIVE_CHECK_VIDEO_COUNT].to_vec();
    build_policy_targets(&operational(at_limit), &default_policy_schedules()).expect("at limit");
}

#[test]
fn policy_targets_reject_empty_roster_subjects_and_missing_schedules() {
    let inputs = PolicyInputs {
        operational_channel_ids: vec!["  ".to_owned()],
        ..PolicyInputs::default()
    };
    let error =
        build_policy_targets(&inputs, &default_policy_schedules()).expect_err("empty subject");
    assert_matches!(
        error,
        Error::Invalid(Invalid::EmptySubject("operational_roster")),
        "{error:?}",
    );
    let mut schedules = default_policy_schedules();
    schedules.remove(&ObservationKind::Schedule);
    let error =
        build_policy_targets(&PolicyInputs::default(), &schedules).expect_err("missing schedule");
    assert_matches!(
        error,
        Error::Invalid(Invalid::ScheduleMissing(ObservationKind::Schedule)),
        "{error:?}",
    );
}

#[test]
fn policy_saturates_extreme_durations_and_priority_without_panicking() {
    assert_eq!(live_freshness_budget(Duration::MAX), Duration::from_mins(5));
    let mut schedules = default_policy_schedules();
    let entry = schedules
        .get_mut(&ObservationKind::VideoLiveCheck)
        .expect("video live check schedule");
    entry.poll_interval = Duration::MAX / 2;
    entry.priority = i16::MIN;
    let inputs = operational(vec![video("vid-extreme", true, Duration::from_hours(2))]);
    let projection = build_policy_targets(&inputs, &schedules).expect("policy builds");
    let videos = video_targets(&projection);
    let extreme = find(&videos, "vid-extreme");
    assert_eq!(
        (extreme.priority, extreme.poll_interval),
        (0, Duration::MAX)
    );
    let error = normalize(projection).expect_err("saturated poll interval fails normalize");
    assert!(error.is_invalid(), "{error:?}");
}
