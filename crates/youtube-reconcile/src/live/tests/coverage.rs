use std::time::SystemTime;

use hololive_model::contracts::sourceobservation::{GlobalChannelCoverageV1, LiveFiltersV1};
use hololive_youtube_canonical::model::LiveStatus;

use super::super::absence::covers;
use super::stored;

fn coverage(channels: &[&str], statuses: &[&str]) -> GlobalChannelCoverageV1 {
    GlobalChannelCoverageV1 {
        requested_channel_ids: channels
            .iter()
            .map(|channel| (*channel).to_owned())
            .collect(),
        group_key: String::new(),
        filters: LiveFiltersV1 {
            statuses: statuses.iter().map(|status| (*status).to_owned()).collect(),
        },
    }
}

fn expected(channels: &[&str], statuses: &[&str], channel: &str, status: LiveStatus) -> bool {
    !channel.is_empty()
        && channels.contains(&channel)
        && (statuses.is_empty() || statuses.contains(&status.into_str()))
}

fn assert_table(channels: &[&str], statuses: &[&str]) {
    let scope = coverage(channels, statuses);
    let queries = ["", "a", "b", "c", " A ", "한글"]
        .into_iter()
        .flat_map(|channel| {
            [LiveStatus::Upcoming, LiveStatus::Live, LiveStatus::Ended]
                .map(|status| (channel, status))
        });
    for (channel, status) in queries {
        let mut session = stored(status, SystemTime::UNIX_EPOCH);
        session.channel_id = channel.to_owned();
        let want = expected(channels, statuses, channel, status);
        assert_eq!(
            covers(&scope, &session),
            want,
            "{channels:?} {statuses:?} {channel:?} {status:?}"
        );
    }
}

#[test]
fn coverage_requires_a_requested_channel_and_an_allowed_status() {
    let channel_sets: [&[&str]; 5] = [&[], &[""], &["a"], &["a", "a", "b", ""], &[" A ", "한글"]];
    let status_sets: [&[&str]; 4] = [&[], &["LIVE"], &["LIVE", "LIVE", "UPCOMING"], &[""]];
    for channels in channel_sets {
        for statuses in status_sets {
            assert_table(channels, statuses);
        }
    }
}

#[test]
fn slots_with_the_same_schedule_keep_their_own_coverage() {
    let mut session = stored(LiveStatus::Live, SystemTime::UNIX_EPOCH);
    session.channel_id = "a".to_owned();
    assert!(covers(&coverage(&["a"], &["LIVE"]), &session));
    assert!(!covers(&coverage(&["b"], &["LIVE"]), &session));
}
