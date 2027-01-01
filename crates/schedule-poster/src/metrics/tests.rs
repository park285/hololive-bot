use super::*;
use crate::config::Target;

const SOPHIA: &str = "UCROQtXcp2loQEmvpe5rhJzQ";
const RADEN: &str = "UCxxxxxxxxxxxxxxxxxxxxxx";

fn targets() -> Vec<Target> {
    [
        (SOPHIA, "2054825907916054528"),
        (RADEN, "1000"),
        ("UCyyyyyyyyyyyyyyyyyyyyyy", ""),
    ]
    .into_iter()
    .map(|(channel_id, x_user_id)| Target {
        channel_id: channel_id.to_owned(),
        x_user_id: x_user_id.to_owned(),
        ..Target::default()
    })
    .collect()
}

fn rendered(metrics: &Metrics) -> String {
    let mut families = Families::default();
    metrics.export(&mut families);
    String::from_utf8(families.render()).expect("utf8 exposition")
}

#[test]
fn every_label_value_is_exposed_before_the_first_event() {
    let text = rendered(&Metrics::new(&targets()));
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
        "# HELP hololive_schedule_poster_x_pages_total Schedule poster reads of collected X timelines per target channel and list by result.",
        "# TYPE hololive_schedule_poster_x_pages_total counter",
        "# TYPE hololive_schedule_poster_x_page_episodes_total counter",
        r#"hololive_schedule_poster_x_page_episodes_total{channel_id="UCROQtXcp2loQEmvpe5rhJzQ",result="succeeded",route="statuses"} 0"#,
        r#"hololive_schedule_poster_x_page_episodes_total{channel_id="UCROQtXcp2loQEmvpe5rhJzQ",result="failed",route="statuses"} 0"#,
        r#"hololive_schedule_poster_x_pages_total{channel_id="UCROQtXcp2loQEmvpe5rhJzQ",result="succeeded",route="statuses"} 0"#,
        r#"hololive_schedule_poster_x_pages_total{channel_id="UCROQtXcp2loQEmvpe5rhJzQ",result="failed",route="statuses"} 0"#,
        r#"hololive_schedule_poster_x_pages_total{channel_id="UCxxxxxxxxxxxxxxxxxxxxxx",result="succeeded",route="statuses"} 0"#,
        r#"hololive_schedule_poster_x_pages_total{channel_id="UCxxxxxxxxxxxxxxxxxxxxxx",result="failed",route="statuses"} 0"#,
        r#"hololive_schedule_poster_x_pages_total{channel_id="UCxxxxxxxxxxxxxxxxxxxxxx",result="failed",route="media"} 0"#,
        r#"hololive_schedule_poster_x_scans_total{result="completed",task="collect"} 0"#,
        r#"hololive_schedule_poster_x_scans_total{result="source_error",task="changes"} 0"#,
        r#"hololive_schedule_poster_collection_total{result="completed"} 0"#,
        r#"hololive_schedule_poster_collection_total{result="source_error"} 0"#,
    ] {
        assert!(
            text.lines().any(|got| got == line),
            "missing {line}\n{text}"
        );
    }
    assert!(!text.contains("UCyyyyyyyyyyyyyyyyyyyyyy"), "{text}");
}

#[test]
fn x_counter_start_is_exposed_with_the_counters_and_survives_collection() {
    const NAME: &str = "hololive_schedule_poster_x_counter_start_timestamp_seconds ";
    let metrics = Metrics::new(&targets());
    let first = rendered(&metrics);
    let mut starts = first.lines().filter_map(|line| line.strip_prefix(NAME));
    let start = starts.next().expect("start alongside initial zeros");
    assert!(start.parse::<f64>().unwrap() > 0.0);
    assert_eq!(starts.next(), None);
    metrics.timeline(TimelineTask::Changes, RADEN, false);
    let next = rendered(&metrics);
    assert_eq!(
        next.lines().find_map(|line| line.strip_prefix(NAME)),
        Some(start)
    );
    assert!(!rendered(&Metrics::new(&[])).contains(NAME));
}

#[test]
fn accounts_sharing_a_channel_export_one_combined_sample_per_result() {
    let mut targets = targets();
    targets.push(Target {
        channel_id: SOPHIA.to_owned(),
        x_user_id: "2000".to_owned(),
        ..Target::default()
    });
    let metrics = Metrics::new(&targets);
    for target in &targets {
        metrics.timeline(TimelineTask::Changes, &target.channel_id, false);
    }
    let text = rendered(&metrics);
    for (metric, result, count) in [
        ("x_pages", "failed", "2"),
        ("x_pages", "succeeded", "0"),
        ("x_page_episodes", "failed", "2"),
        ("x_page_episodes", "succeeded", "0"),
    ] {
        let series = format!(
            r#"hololive_schedule_poster_{metric}_total{{channel_id="{SOPHIA}",result="{result}",route="statuses"}} "#
        );
        let mut samples = text.lines().filter_map(|line| line.strip_prefix(&series));
        assert_eq!(samples.next(), Some(count), "{series}");
        assert_eq!(samples.next(), None, "{series}");
    }
}

#[test]
fn events_count_under_their_label() {
    let metrics = Metrics::new(&targets());
    metrics.rows(RowsResult::Stale);
    metrics.post(PostStatus::Matched);
    metrics.post(PostStatus::Revoked);
    metrics.cycle(CycleResult::Paused);
    metrics.completed_at(1_764_979_200);
    metrics.timeline(TimelineTask::Changes, RADEN, false);
    metrics.timeline(TimelineTask::Changes, RADEN, false);
    metrics.timeline(TimelineTask::Changes, SOPHIA, true);
    metrics.timeline(TimelineTask::Collect, SOPHIA, false);
    metrics.timeline(TimelineTask::Changes, "UCzzzzzzzzzzzzzzzzzzzzzz", false);
    let text = rendered(&metrics);
    for line in [
        r#"hololive_schedule_poster_rows_total{result="stale"} 1"#,
        r#"hololive_schedule_poster_posts_total{outcome="matched"} 1"#,
        r#"hololive_schedule_poster_change_cycles_total{result="paused"} 1"#,
        "hololive_schedule_poster_change_last_completed_timestamp_seconds 1.7649792e+09",
        r#"hololive_schedule_poster_x_pages_total{channel_id="UCxxxxxxxxxxxxxxxxxxxxxx",result="failed",route="statuses"} 2"#,
        r#"hololive_schedule_poster_x_pages_total{channel_id="UCxxxxxxxxxxxxxxxxxxxxxx",result="succeeded",route="statuses"} 0"#,
        r#"hololive_schedule_poster_x_pages_total{channel_id="UCROQtXcp2loQEmvpe5rhJzQ",result="succeeded",route="statuses"} 1"#,
        r#"hololive_schedule_poster_x_pages_total{channel_id="UCROQtXcp2loQEmvpe5rhJzQ",result="failed",route="statuses"} 0"#,
        r#"hololive_schedule_poster_x_pages_total{channel_id="UCROQtXcp2loQEmvpe5rhJzQ",result="failed",route="media"} 1"#,
        r#"hololive_schedule_poster_x_page_episodes_total{channel_id="UCROQtXcp2loQEmvpe5rhJzQ",result="failed",route="media"} 1"#,
        r#"hololive_schedule_poster_x_scans_total{result="source_error",task="changes"} 3"#,
        r#"hololive_schedule_poster_x_scans_total{result="completed",task="changes"} 1"#,
        r#"hololive_schedule_poster_x_scans_total{result="source_error",task="collect"} 1"#,
    ] {
        assert!(
            text.lines().any(|got| got == line),
            "missing {line}\n{text}"
        );
    }
    assert!(!text.contains("UCzzzzzzzzzzzzzzzzzzzzzz"), "{text}");
}
