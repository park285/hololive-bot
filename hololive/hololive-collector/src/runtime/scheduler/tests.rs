mod cycle;
mod polls;
mod stop;
mod streaks;

use std::time::Duration;

use hololive_collector_core::collection::JobKind;
use hololive_collector_lease::JobSpec;

fn spec(index: usize) -> JobSpec {
    JobSpec::new(
        JobKind::CommunityCollect,
        &format!("channel:{index}"),
        Duration::from_mins(1),
    )
    .expect("spec")
}
