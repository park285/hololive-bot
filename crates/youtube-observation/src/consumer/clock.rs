use std::time::{Duration, SystemTime, UNIX_EPOCH};

pub(super) const UNSET_CLOCK_BEFORE_EPOCH: Duration = Duration::from_hours(17_259_888);

pub(super) fn stored_unset_clock() -> SystemTime {
    UNIX_EPOCH - UNSET_CLOCK_BEFORE_EPOCH
}

pub(super) fn loaded_clock(stored: SystemTime) -> SystemTime {
    if stored == stored_unset_clock() {
        UNIX_EPOCH
    } else {
        stored
    }
}

pub(super) fn stored_clock(clock: SystemTime) -> SystemTime {
    if clock == UNIX_EPOCH {
        stored_unset_clock()
    } else {
        clock
    }
}
