use std::time::Duration;

use hololive_shared::exposition::Families;

use super::{Metrics, minute_label};
use crate::checker::policy::Window;
use crate::checker::testing::at;
use crate::ledger::PublishCounts;

fn window() -> Window {
    let end = at("2026-04-14T03:00:00Z");
    Window {
        start: end - time::Duration::seconds(75),
        end,
        capped: false,
        initial: true,
    }
}

fn rendered(metrics: &Metrics) -> String {
    let mut families = Families::default();
    metrics.export(&mut families);
    String::from_utf8(families.render()).expect("utf-8 exposition")
}

#[test]
fn minute_labels_match_go_buckets() {
    let cases = [
        (-1, "negative"),
        (0, "0"),
        (60, "60"),
        (61, "61_120"),
        (120, "61_120"),
        (121, "121_360"),
        (360, "121_360"),
        (361, "360_plus"),
    ];
    for (minute, label) in cases {
        assert_eq!(minute_label(minute), label);
    }
}

#[test]
fn export_renders_go_metric_contract() {
    let metrics = Metrics::default();
    metrics.upcoming("selected", Some((5, "current_bucket")), &window());
    metrics.upcoming("no_target", None, &window());
    metrics.live_catchup("selected");
    metrics.persisted("loaded", "live", 2);
    metrics.persisted("empty", "all", 0);
    metrics.guardrail("pending_grace");
    let counts = PublishCounts {
        requested_deliveries: 3,
        processed_deliveries: 3,
        inserted_deliveries: 2,
        duplicate_deliveries: 1,
        hash_conflict_events: 1,
        ..PublishCounts::default()
    };
    metrics.publish(Duration::from_millis(20), &counts);
    metrics.wakeup();
    let text = rendered(&metrics);
    let expected = [
        r#"hololive_alarm_youtube_upcoming_decisions_total{initial_observation="true",minute="5",result="selected",selection="current_bucket",window_capped="false"} 1"#,
        r#"hololive_alarm_youtube_upcoming_decisions_total{initial_observation="true",minute="none",result="no_target",selection="none",window_capped="false"} 1"#,
        r#"hololive_alarm_youtube_live_catchup_decisions_total{result="selected"} 1"#,
        r#"hololive_alarm_youtube_persisted_live_sessions_total{result="loaded",status="live"} 2"#,
        r#"hololive_alarm_youtube_live_guardrail_total{result="pending_grace"} 1"#,
        r#"alarm_dispatch_publish_batch_duration_seconds_bucket{le="0.025"} 1"#,
        "alarm_dispatch_publish_batch_duration_seconds_count 1",
        "alarm_dispatch_publish_requested_deliveries_total 3",
        "alarm_dispatch_publish_processed_deliveries_total 3",
        "alarm_dispatch_publish_inserted_deliveries_total 2",
        "alarm_dispatch_publish_duplicate_deliveries_total 1",
        "alarm_dispatch_publish_hash_conflict_total 1",
        "alarm_dispatch_wakeup_sent_total 1",
        "alarm_dispatch_wakeup_suppressed_total 0",
        "alarm_dispatch_wakeup_failed_total 0",
        "alarm_dispatch_wakeup_expire_failed_total 0",
        "# HELP alarm_dispatch_publish_batch_duration_seconds Alarm dispatch publisher batch duration in seconds.",
    ];
    for line in expected {
        assert!(
            text.lines().any(|rendered| rendered == line),
            "missing {line}\n{text}"
        );
    }
    assert!(!text.contains("status=\"all\""), "{text}");
}
