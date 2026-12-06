use std::panic::AssertUnwindSafe;

use crate::youtube::engine::surface;

#[tokio::test]
async fn a_panicking_background_loop_reaches_the_runner() {
    let joined = tokio::spawn(async { panic!("aggregate loop exploded") }).await;
    let rethrown = std::panic::catch_unwind(AssertUnwindSafe(|| surface(joined)));
    let payload = rethrown.expect_err("a loop panic must not be swallowed");
    assert_eq!(
        payload.downcast_ref::<&str>(),
        Some(&"aggregate loop exploded")
    );
}

#[tokio::test]
async fn a_finished_background_loop_is_quiet() {
    surface(tokio::spawn(async {}).await);
}
