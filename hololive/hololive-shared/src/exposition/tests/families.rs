use std::collections::BTreeMap;
use std::sync::Arc;
use std::sync::atomic::{AtomicU64, Ordering};

use logging::Stats;
use workercontract::{MetricFamily, MetricSample, MetricType, MetricValue};

use crate::exposition::{Families, Gather, Metric, Sources};
use crate::postgres::Pool;
use crate::postgres::tests::support;

const POOL_SERIES: [&str; 12] = [
    "hololive_db_pool_acquire_duration_seconds_total{pool=\"{p}\"}",
    "hololive_db_pool_acquires_total{pool=\"{p}\"}",
    "hololive_db_pool_canceled_acquires_total{pool=\"{p}\"}",
    "hololive_db_pool_conns{pool=\"{p}\",state=\"acquired\"}",
    "hololive_db_pool_conns{pool=\"{p}\",state=\"constructing\"}",
    "hololive_db_pool_conns{pool=\"{p}\",state=\"idle\"}",
    "hololive_db_pool_empty_acquire_wait_seconds_total{pool=\"{p}\"}",
    "hololive_db_pool_empty_acquires_total{pool=\"{p}\"}",
    "hololive_db_pool_max_conns{pool=\"{p}\"}",
    "hololive_db_pool_max_idle_destroy_total{pool=\"{p}\"}",
    "hololive_db_pool_max_lifetime_destroy_total{pool=\"{p}\"}",
    "hololive_db_pool_new_conns_total{pool=\"{p}\"}",
];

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

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn pools_share_families_under_their_pool_label() {
    let pool = Pool::open(&support::server().config(), &support::options())
        .await
        .expect("open pool");
    let mut families = Families::default();
    families.pool("runtime", &pool);
    families.pool("maintenance", &pool);
    let text = String::from_utf8(families.render()).expect("utf-8");
    let samples: Vec<&str> = text.lines().filter(|line| !line.starts_with('#')).collect();
    assert_eq!(samples.len(), 24, "{text}");
    for name in ["runtime", "maintenance"] {
        for series in POOL_SERIES {
            let prefix = series.replace("{p}", name);
            assert!(
                samples.iter().any(|sample| sample.starts_with(&prefix)),
                "{prefix} missing in {text}"
            );
        }
    }
    assert_eq!(text.matches("# TYPE ").count(), 10);
    assert!(text.contains("# TYPE hololive_db_pool_conns gauge\n"));
    assert!(text.contains("# TYPE hololive_db_pool_new_conns_total counter\n"));
    pool.close();
}

type ExpectedFamily = (&'static str, &'static str, &'static str);

const EXPECTED_FAMILIES: [ExpectedFamily; 13] = [
    (
        "iris_stack_logging_file_dropped_total",
        "counter",
        "File log writes dropped because the async file queue was full.",
    ),
    (
        "iris_stack_logging_file_write_failed_total",
        "counter",
        "File log writes that returned an error or short write.",
    ),
    (
        "iris_stack_logging_stdout_dropped_total",
        "counter",
        "Log records lost from the stdout copy.",
    ),
    (
        "iris_stack_logging_stdout_truncated_total",
        "counter",
        "Log records shortened in the stdout copy.",
    ),
    (
        "process_cpu_seconds_total",
        "counter",
        "Total user and system CPU time spent in seconds.",
    ),
    (
        "process_max_fds",
        "gauge",
        "Maximum number of open file descriptors.",
    ),
    (
        "process_network_receive_bytes_total",
        "counter",
        "Number of bytes received by the process over the network.",
    ),
    (
        "process_network_transmit_bytes_total",
        "counter",
        "Number of bytes sent by the process over the network.",
    ),
    (
        "process_open_fds",
        "gauge",
        "Number of open file descriptors.",
    ),
    (
        "process_resident_memory_bytes",
        "gauge",
        "Resident memory size in bytes.",
    ),
    (
        "process_start_time_seconds",
        "gauge",
        "Start time of the process since unix epoch in seconds.",
    ),
    (
        "process_virtual_memory_bytes",
        "gauge",
        "Virtual memory size in bytes.",
    ),
    (
        "process_virtual_memory_max_bytes",
        "gauge",
        "Maximum amount of virtual memory available in bytes.",
    ),
];

fn declared(text: &str, prefix: &str) -> BTreeMap<String, String> {
    text.lines()
        .filter_map(|line| line.strip_prefix(prefix))
        .filter_map(|rest| rest.split_once(' '))
        .map(|(name, value)| (name.to_owned(), value.to_owned()))
        .collect()
}

#[tokio::test]
async fn runtime_families_expose_expected_logging_and_process_metrics() {
    let text = String::from_utf8(Sources::default().collect().await.render()).expect("utf-8");
    let (help, kind) = (declared(&text, "# HELP "), declared(&text, "# TYPE "));
    let expected_kind: BTreeMap<String, String> = EXPECTED_FAMILIES
        .iter()
        .map(|&(name, metric_type, _)| (name.to_owned(), metric_type.to_owned()))
        .collect();
    let expected_help: BTreeMap<String, String> = EXPECTED_FAMILIES
        .iter()
        .map(|&(name, _, metric_help)| (name.to_owned(), metric_help.to_owned()))
        .collect();
    assert_eq!(kind, expected_kind);
    assert_eq!(help, expected_help);
}

#[tokio::test]
async fn extra_gatherers_add_families_at_scrape_time() {
    let scraped = Arc::new(AtomicU64::new(0));
    let seen = Arc::clone(&scraped);
    let extra: Gather = Arc::new(move |mut families: Families| {
        let count = seen.fetch_add(1, Ordering::Relaxed) + 1;
        Box::pin(async move {
            families.add_count(
                Metric::gauge(
                    "hololive_test_scrapes",
                    "Scrapes observed by the test gatherer.",
                ),
                &[],
                count,
            );
            families
        })
    });
    let exposition = Sources {
        extra: vec![extra],
        ..Sources::default()
    }
    .exposition();
    let first = String::from_utf8(exposition().await).expect("utf-8");
    let second = String::from_utf8(exposition().await).expect("utf-8");
    assert!(first.contains("\nhololive_test_scrapes 1\n"), "{first}");
    assert!(second.contains("\nhololive_test_scrapes 2\n"), "{second}");
}
