use std::time::Duration;

use hololive_model::contracts::sourceobservation::MAX_PROJECTION_TARGET_COUNT;

pub const MAX_TARGET_COUNT: usize = MAX_PROJECTION_TARGET_COUNT;

pub(super) const MAX_REASON_COUNT: usize = 50_000;

pub const MAX_INPUT_CHANNEL_COUNT: usize = 10_000;

pub const MAX_INPUT_LIVE_CHECK_VIDEO_COUNT: usize = 1_000;

pub const MIN_VALIDITY: Duration = Duration::from_secs(5);

pub const MAX_VALIDITY: Duration = Duration::from_hours(24);
