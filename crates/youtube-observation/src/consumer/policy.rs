use std::time::Duration;

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct ChannelPolicy {
    pub profile_clear_min_observations: i32,
    pub profile_clear_stability: Duration,
    pub photo_change_min_observations: i32,
    pub photo_change_stability: Duration,
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct Graces {
    pub content: Duration,
    pub live: Duration,
    pub live_unresolvable: Duration,
}
