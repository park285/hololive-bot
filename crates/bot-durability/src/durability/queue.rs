use std::time::Duration;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct ReadyQueueSnapshot {
    pub depth: u64,
    pub oldest_age: Duration,
}
