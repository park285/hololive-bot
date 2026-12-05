mod cycle;
mod polls;
mod stop;
mod streaks;

use std::time::Duration;

use crate::collection::JobKind;
use crate::joblease::JobSpec;

fn spec(index: usize) -> JobSpec {
    JobSpec::new(
        JobKind::CommunityCollect,
        &format!("channel:{index}"),
        Duration::from_mins(1),
    )
    .expect("spec")
}
