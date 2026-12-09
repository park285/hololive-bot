use std::io;

use super::{Context, Failure, render};

#[test]
fn wrapped_failures_render_the_full_source_chain() {
    let inner: Result<(), io::Error> = Err(io::Error::other("disk gone"));
    let failure = inner
        .context("read profile")
        .context("load collector worker profile")
        .expect_err("chain");
    assert_eq!(failure.to_string(), "load collector worker profile");
    assert_eq!(
        render(&failure),
        "load collector worker profile: read profile: disk gone"
    );
}

#[test]
fn joined_failures_keep_each_chain_on_its_own_line() {
    let joined = Failure::join([
        Failure::wrap("load server config", Failure::new("bad port")),
        Failure::new("load logging config"),
    ])
    .expect("two failures");
    assert_eq!(
        render(&joined),
        "load server config: bad port\nload logging config"
    );
    assert!(Failure::join([]).is_none());
}
