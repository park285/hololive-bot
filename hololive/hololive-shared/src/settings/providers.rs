use std::time::Duration;

pub const HOLODEX_DEFAULT_BASE_URL: &str = "https://holodex.net/api/v2";
pub const HOLODEX_DEFAULT_TIMEOUT: Duration = Duration::from_secs(25);
pub const OFFICIAL_SCHEDULE_DEFAULT_BASE_URL: &str = "https://schedule.hololive.tv";
pub const OFFICIAL_SCHEDULE_DEFAULT_TIMEOUT: Duration = Duration::from_secs(15);
pub const OFFICIAL_SCHEDULE_DEFAULT_PAGE_CACHE_TTL: Duration = Duration::from_secs(15);
