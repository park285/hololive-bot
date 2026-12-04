mod float;
pub(crate) mod process;
#[cfg(test)]
mod tests;

use std::collections::BTreeMap;
use std::sync::Arc;
use std::time::SystemTime;

use workercontract::{MetricFamily, MetricType, Registry};

use crate::httpserver::{Exposition, Metrics};
use crate::logging;
use crate::postgres::{Pool, PoolMetricKind};

pub use self::float::format_float;

const POOL_PREFIX: &str = "hololive_db_pool_";
const LOGGING: [Metric<'static>; 3] = [
    Metric::counter(
        "iris_stack_logging_stdout_dropped_total",
        "Log records lost from the stdout copy.",
    ),
    Metric::counter(
        "iris_stack_logging_stdout_truncated_total",
        "Log records shortened in the stdout copy.",
    ),
    Metric::counter(
        "iris_stack_logging_file_write_failed_total",
        "File log writes that returned an error or short write.",
    ),
];

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Metric<'a> {
    pub name: &'a str,
    pub help: &'a str,
    pub kind: Kind,
}

impl<'a> Metric<'a> {
    pub const fn counter(name: &'a str, help: &'a str) -> Self {
        Self {
            name,
            help,
            kind: Kind::Counter,
        }
    }

    pub const fn gauge(name: &'a str, help: &'a str) -> Self {
        Self {
            name,
            help,
            kind: Kind::Gauge,
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Kind {
    Counter,
    Gauge,
}

impl Kind {
    const fn as_str(self) -> &'static str {
        match self {
            Self::Counter => "counter",
            Self::Gauge => "gauge",
        }
    }
}

struct Family {
    help: String,
    kind: Kind,
    samples: Vec<String>,
}

#[derive(Default)]
pub struct Families(BTreeMap<String, Family>);

impl Families {
    pub fn add(&mut self, metric: Metric<'_>, labels: &[(&str, &str)], value: f64) {
        self.add_text(metric, labels, &format_float(value));
    }

    fn add_text(&mut self, metric: Metric<'_>, labels: &[(&str, &str)], value: &str) {
        let family = self
            .0
            .entry(metric.name.to_owned())
            .or_insert_with(|| Family {
                help: metric.help.to_owned(),
                kind: metric.kind,
                samples: Vec::new(),
            });
        let mut line = metric.name.to_owned();
        line.push_str(&label_text(labels));
        line.push(' ');
        line.push_str(value);
        family.samples.push(line);
    }

    pub fn pool(&mut self, name: &str, pool: &Pool) {
        pool.visit_metrics(|metric| {
            let kind = match metric.kind {
                PoolMetricKind::Counter => Kind::Counter,
                PoolMetricKind::Gauge => Kind::Gauge,
            };
            let family = [POOL_PREFIX, metric.suffix].concat();
            let labels = metric.state.map_or_else(
                || vec![("pool", name)],
                |state| vec![("pool", name), ("state", state)],
            );
            let series = Metric {
                name: &family,
                help: metric.help,
                kind,
            };
            self.add(series, &labels, metric.value);
        });
    }

    pub fn logging(&mut self, stats: logging::Stats) {
        let values = [
            stats.stdout_dropped,
            stats.stdout_truncated,
            stats.file_write_failed,
        ];
        for (metric, value) in LOGGING.into_iter().zip(values) {
            self.add_text(metric, &[], &value.to_string());
        }
    }

    pub fn process(&mut self) {
        process::Snapshot::read().record(self);
    }

    pub fn workers(&mut self, families: &[MetricFamily]) {
        for family in families {
            let kind = match family.kind {
                MetricType::Counter => Kind::Counter,
                MetricType::Gauge => Kind::Gauge,
            };
            for sample in &family.samples {
                let labels: Vec<(&str, &str)> = sample
                    .labels
                    .iter()
                    .map(|(name, value)| (*name, value.as_str()))
                    .collect();
                let metric = Metric {
                    name: family.name,
                    help: family.help,
                    kind,
                };
                self.add_text(metric, &labels, &sample.value.to_string());
            }
        }
    }

    pub fn render(&self) -> Vec<u8> {
        let mut out = String::new();
        for (name, family) in &self.0 {
            for part in [
                "# HELP ",
                name,
                " ",
                &escape(&family.help, false),
                "\n# TYPE ",
                name,
                " ",
                family.kind.as_str(),
                "\n",
            ] {
                out.push_str(part);
            }
            for sample in &family.samples {
                out.push_str(sample);
                out.push('\n');
            }
        }
        out.into_bytes()
    }
}

#[derive(Clone, Default)]
pub struct Sources {
    pub pools: Vec<(String, Pool)>,
    pub workers: Option<Arc<Registry>>,
}

impl Sources {
    pub fn gather(&self) -> Families {
        let mut families = Families::default();
        for (name, pool) in &self.pools {
            families.pool(name, pool);
        }
        families.logging(logging::stats());
        families.process();
        if let Some(registry) = &self.workers {
            families.workers(&registry.metrics(SystemTime::now()));
        }
        families
    }

    pub fn exposition(self) -> Exposition {
        Arc::new(move || self.gather().render())
    }

    pub fn metrics(self) -> Metrics {
        Metrics {
            workers: self.workers.clone(),
            exposition: self.exposition(),
        }
    }
}

fn label_text(labels: &[(&str, &str)]) -> String {
    if labels.is_empty() {
        return String::new();
    }
    let mut sorted = labels.to_vec();
    sorted.sort_unstable_by_key(|(name, _)| *name);
    let mut text = String::from("{");
    for (position, (name, value)) in sorted.iter().enumerate() {
        if position > 0 {
            text.push(',');
        }
        for part in [*name, "=\"", &escape(value, true), "\""] {
            text.push_str(part);
        }
    }
    text.push('}');
    text
}

fn escape(text: &str, quotes: bool) -> String {
    let mut escaped = String::with_capacity(text.len());
    for character in text.chars() {
        match character {
            '\\' => escaped.push_str("\\\\"),
            '\n' => escaped.push_str("\\n"),
            '"' if quotes => escaped.push_str("\\\""),
            other => escaped.push(other),
        }
    }
    escaped
}
