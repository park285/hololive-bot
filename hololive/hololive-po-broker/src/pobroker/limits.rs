use std::time::Duration;

pub const PROTOCOL_VERSION: i64 = 2;

pub(super) const OPERATION_LIMIT: Duration = Duration::from_secs(8);

pub(super) const REQUEST_LIMIT: usize = 1 << 20;
