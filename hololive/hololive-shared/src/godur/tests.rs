use std::time::Duration;

use super::format;

#[test]
fn durations_render_like_go_duration_string() {
    for (duration, text) in [
        (Duration::ZERO, "0s"),
        (Duration::from_nanos(1), "1ns"),
        (Duration::from_nanos(1_500), "1.5\u{b5}s"),
        (Duration::from_millis(100), "100ms"),
        (Duration::from_micros(1_250), "1.25ms"),
        (Duration::from_secs(1), "1s"),
        (Duration::from_millis(1_500), "1.5s"),
        (Duration::from_secs(60), "1m0s"),
        (Duration::from_secs(600), "10m0s"),
        (Duration::from_secs(3_600), "1h0m0s"),
        (Duration::from_secs(3_661), "1h1m1s"),
        (
            Duration::from_nanos(90_061_000_000_001),
            "25h1m1.000000001s",
        ),
        (
            Duration::from_nanos(i64::MAX.cast_unsigned()),
            "2562047h47m16.854775807s",
        ),
    ] {
        assert_eq!(format(duration), text, "{duration:?}");
    }
}
