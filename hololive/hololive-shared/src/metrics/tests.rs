use std::collections::BTreeMap;

use logging::Stats;
use workercontract::{MetricFamily, MetricSample, MetricType, MetricValue};

use crate::metrics::{Families, Metric};

#[test]
fn families_merge_by_name_and_render_sorted() {
    let mut families = Families::default();
    families.add(Metric::counter("zeta_total", "Z."), &[], 1.0);
    families.add(
        Metric::gauge("alpha", "Help with \\ and\nnewline."),
        &[("state", "a\"b"), ("pool", "main")],
        0.5,
    );
    families.add(
        Metric::counter("alpha", "ignored"),
        &[("pool", "other")],
        1e6,
    );
    families.logging(Stats {
        stdout_dropped: 3,
        stdout_truncated: 0,
        file_write_failed: 1,
        file_dropped: 2,
    });
    let text = String::from_utf8(families.render()).expect("utf-8");
    assert_eq!(
        text,
        concat!(
            "# HELP alpha Help with \\\\ and\\nnewline.\n",
            "# TYPE alpha gauge\n",
            "alpha{pool=\"main\",state=\"a\\\"b\"} 0.5\n",
            "alpha{pool=\"other\"} 1e+06\n",
            "# HELP iris_stack_logging_file_dropped_total File log writes dropped because the async file queue was full.\n",
            "# TYPE iris_stack_logging_file_dropped_total counter\n",
            "iris_stack_logging_file_dropped_total 2\n",
            "# HELP iris_stack_logging_file_write_failed_total File log writes that returned an error or short write.\n",
            "# TYPE iris_stack_logging_file_write_failed_total counter\n",
            "iris_stack_logging_file_write_failed_total 1\n",
            "# HELP iris_stack_logging_stdout_dropped_total Log records lost from the stdout copy.\n",
            "# TYPE iris_stack_logging_stdout_dropped_total counter\n",
            "iris_stack_logging_stdout_dropped_total 3\n",
            "# HELP iris_stack_logging_stdout_truncated_total Log records shortened in the stdout copy.\n",
            "# TYPE iris_stack_logging_stdout_truncated_total counter\n",
            "iris_stack_logging_stdout_truncated_total 0\n",
            "# HELP zeta_total Z.\n",
            "# TYPE zeta_total counter\n",
            "zeta_total 1\n",
        )
    );
}

#[test]
fn worker_families_keep_their_contract_values() {
    let mut families = Families::default();
    families.workers(&[MetricFamily {
        name: "iris_stack_worker_enabled",
        help: "Worker enabled.",
        kind: MetricType::Gauge,
        samples: vec![MetricSample {
            labels: BTreeMap::from([("worker", "collector".to_owned())]),
            value: MetricValue::Seconds { millis: 1500 },
        }],
    }]);
    let text = String::from_utf8(families.render()).expect("utf-8");
    assert!(
        text.ends_with("iris_stack_worker_enabled{worker=\"collector\"} 1.5\n"),
        "{text}"
    );
}
