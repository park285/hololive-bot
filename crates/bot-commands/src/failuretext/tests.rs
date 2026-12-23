use std::io;

use hololive_shared::failure::Failure;

use super::distinct_causes;

#[derive(Debug, thiserror::Error)]
#[error("load profile: {0}")]
struct LoadProfile(#[source] io::Error);

#[test]
fn a_cause_that_repeats_the_last_segment_is_written_once() {
    let repeated = Failure::wrap("start worker", LoadProfile(io::Error::other("disk gone")));
    assert_eq!(
        distinct_causes(&repeated),
        "start worker: load profile: disk gone"
    );

    let partial = Failure::wrap("open support", Failure::new("port"));
    assert_eq!(distinct_causes(&partial), "open support: port");
}
