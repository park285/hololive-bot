use super::*;

fn rendered(metrics: &Metrics) -> String {
    let mut families = Families::default();
    metrics.export(&mut families);
    String::from_utf8(families.render()).expect("utf8 exposition")
}

#[test]
fn every_label_value_is_exposed_before_the_first_event() {
    let text = rendered(&Metrics::default());
    for line in [
        "# HELP hololive_schedule_poster_rows_total Schedule poster row extraction outcomes per poster.",
        "# TYPE hololive_schedule_poster_rows_total counter",
        r#"hololive_schedule_poster_rows_total{result="succeeded"} 0"#,
        r#"hololive_schedule_poster_rows_total{result="failed"} 0"#,
        r#"hololive_schedule_poster_rows_total{result="stale"} 0"#,
        r#"hololive_schedule_poster_rows_total{result="store_error"} 0"#,
        "# HELP hololive_schedule_poster_posts_total Schedule poster change detection outcomes per post.",
        r#"hololive_schedule_poster_posts_total{outcome="not_relevant"} 0"#,
        r#"hololive_schedule_poster_posts_total{outcome="relevant"} 0"#,
        r#"hololive_schedule_poster_posts_total{outcome="matched"} 0"#,
        r#"hololive_schedule_poster_posts_total{outcome="judge_failed"} 0"#,
        r#"hololive_schedule_poster_posts_total{outcome="match_failed"} 0"#,
        "# HELP hololive_schedule_poster_change_cycles_total Schedule poster change detection cycles by result.",
        r#"hololive_schedule_poster_change_cycles_total{result="completed"} 0"#,
        r#"hololive_schedule_poster_change_cycles_total{result="paused"} 0"#,
        r#"hololive_schedule_poster_change_cycles_total{result="store_error"} 0"#,
        "# HELP hololive_schedule_poster_change_last_completed_timestamp_seconds Unix time of the last completed schedule poster change detection cycle.",
        "# TYPE hololive_schedule_poster_change_last_completed_timestamp_seconds gauge",
        "hololive_schedule_poster_change_last_completed_timestamp_seconds 0",
    ] {
        assert!(
            text.lines().any(|got| got == line),
            "missing {line}\n{text}"
        );
    }
}

#[test]
fn events_count_under_their_label() {
    let metrics = Metrics::default();
    metrics.rows(RowsResult::Stale);
    metrics.post(PostStatus::Matched);
    metrics.post(PostStatus::Revoked);
    metrics.cycle(CycleResult::Paused);
    metrics.completed_at(1_764_979_200);
    let text = rendered(&metrics);
    for line in [
        r#"hololive_schedule_poster_rows_total{result="stale"} 1"#,
        r#"hololive_schedule_poster_posts_total{outcome="matched"} 1"#,
        r#"hololive_schedule_poster_change_cycles_total{result="paused"} 1"#,
        "hololive_schedule_poster_change_last_completed_timestamp_seconds 1.7649792e+09",
    ] {
        assert!(
            text.lines().any(|got| got == line),
            "missing {line}\n{text}"
        );
    }
}
