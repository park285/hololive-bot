pub(crate) mod process;
#[cfg(test)]
mod tests;

use std::collections::BTreeMap;
use std::future::Future;
use std::pin::Pin;
use std::sync::Arc;

use workercontract::{MetricFamily, MetricType, Registry, SampleTime};

use crate::httpclientmetrics::Recorder;
use crate::httpserver::{Exposition, Metrics};
use crate::postgres::{Pool, PoolMetricKind};

const POOL_PREFIX: &str = "hololive_db_pool_";
const LOGGING: [Metric<'static>; 4] = [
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
    Metric::counter(
        "iris_stack_logging_file_dropped_total",
        "File log writes dropped because the async file queue was full.",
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

    pub const fn histogram(name: &'a str, help: &'a str) -> Self {
        Self {
            name,
            help,
            kind: Kind::Histogram,
        }
    }
}

pub struct Histogram<'a> {
    pub buckets: &'a [(f64, u64)],
    pub sum: f64,
    pub count: u64,
}

#[derive(Clone, Debug)]
pub struct Observations {
    bounds: &'static [f64],
    buckets: Vec<u64>,
    sum: f64,
    count: u64,
}

impl Observations {
    pub fn new(bounds: &'static [f64]) -> Self {
        Self {
            bounds,
            buckets: vec![0; bounds.len()],
            sum: 0.0,
            count: 0,
        }
    }

    pub fn observe(&mut self, value: f64) {
        for (bound, bucket) in self.bounds.iter().zip(&mut self.buckets) {
            if value <= *bound {
                *bucket += 1;
            }
        }
        self.sum += value;
        self.count += 1;
    }

    pub fn export(&self, families: &mut Families, metric: Metric<'_>, labels: &[(&str, &str)]) {
        let buckets: Vec<(f64, u64)> = self
            .bounds
            .iter()
            .copied()
            .zip(self.buckets.iter().copied())
            .collect();
        let histogram = Histogram {
            buckets: &buckets,
            sum: self.sum,
            count: self.count,
        };
        families.histogram(metric, labels, &histogram);
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Kind {
    Counter,
    Gauge,
    Histogram,
}

impl Kind {
    const fn as_str(self) -> &'static str {
        match self {
            Self::Counter => "counter",
            Self::Gauge => "gauge",
            Self::Histogram => "histogram",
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

    pub fn add_count(&mut self, metric: Metric<'_>, labels: &[(&str, &str)], value: u64) {
        self.add_text(metric, labels, &value.to_string());
    }

    pub fn histogram(
        &mut self,
        metric: Metric<'_>,
        labels: &[(&str, &str)],
        histogram: &Histogram<'_>,
    ) {
        let family = self.family(metric);
        let base = label_text(labels);
        let open = base
            .strip_suffix('}')
            .map_or_else(|| "{".to_owned(), |open| format!("{open},"));
        for (bound, count) in histogram
            .buckets
            .iter()
            .copied()
            .chain([(f64::INFINITY, histogram.count)])
        {
            let le = format_float(bound);
            family
                .samples
                .push(format!("{}_bucket{open}le=\"{le}\"}} {count}", metric.name));
        }
        let sum = format_float(histogram.sum);
        family
            .samples
            .push(format!("{}_sum{base} {sum}", metric.name));
        family
            .samples
            .push(format!("{}_count{base} {}", metric.name, histogram.count));
    }

    fn family(&mut self, metric: Metric<'_>) -> &mut Family {
        self.0
            .entry(metric.name.to_owned())
            .or_insert_with(|| Family {
                help: metric.help.to_owned(),
                kind: metric.kind,
                samples: Vec::new(),
            })
    }

    fn add_text(&mut self, metric: Metric<'_>, labels: &[(&str, &str)], value: &str) {
        let mut line = metric.name.to_owned();
        line.push_str(&label_text(labels));
        line.push(' ');
        line.push_str(value);
        self.family(metric).samples.push(line);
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
            stats.file_dropped,
        ];
        for (metric, value) in LOGGING.into_iter().zip(values) {
            self.add_text(metric, &[], &value.to_string());
        }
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

pub type GatherFuture = Pin<Box<dyn Future<Output = Families> + Send>>;
pub type Gather = Arc<dyn Fn(Families) -> GatherFuture + Send + Sync>;

#[derive(Clone, Default)]
pub struct Sources {
    pub pools: Vec<(String, Pool)>,
    pub workers: Option<Arc<Registry>>,
    pub extra: Vec<Gather>,
}

impl Sources {
    fn gather(&self, process: &process::Snapshot) -> Families {
        let mut families = Families::default();
        for (name, pool) in &self.pools {
            families.pool(name, pool);
        }
        families.logging(logging::stats());
        Recorder::global().export(&mut families);
        process.record(&mut families);
        if let Some(registry) = &self.workers {
            families.workers(&registry.metrics(SampleTime::now()));
        }
        families
    }

    pub async fn collect(&self) -> Families {
        let process = process::Snapshot::load().await;
        let mut families = self.gather(&process);
        for extra in &self.extra {
            families = extra(families).await;
        }
        families
    }

    pub fn exposition(self) -> Exposition {
        let sources = Arc::new(self);
        Arc::new(move || {
            let sources = Arc::clone(&sources);
            Box::pin(async move { sources.collect().await.render() })
        })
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

fn format_float(value: f64) -> String {
    if let Some(special) = format_special_float(value) {
        return special;
    }
    let mut buf = ryu::Buffer::new();
    let raw = buf.format_finite(value);
    let (negative, digits, exp) = extract_ryu_digits(raw);
    let sign = if negative { "-" } else { "" };
    if digits.is_empty() {
        return format!("{sign}0");
    }
    if (-4..6).contains(&exp) {
        format_decimal(sign, &digits, exp)
    } else {
        format_scientific(sign, &digits, exp)
    }
}

fn format_special_float(value: f64) -> Option<String> {
    if value.is_nan() {
        Some("NaN".to_owned())
    } else if value == f64::INFINITY {
        Some("+Inf".to_owned())
    } else if value == f64::NEG_INFINITY {
        Some("-Inf".to_owned())
    } else if value == 0.0 && value.is_sign_negative() {
        Some("-0".to_owned())
    } else if value == 0.0 {
        Some("0".to_owned())
    } else {
        None
    }
}

fn extract_ryu_digits(raw: &str) -> (bool, String, i32) {
    let (negative, unsigned) = match raw.strip_prefix('-') {
        Some(rest) => (true, rest),
        None => (false, raw),
    };
    let (mantissa, raw_exp) = match unsigned.split_once('e') {
        Some((m, e)) => (m, e.parse::<i32>().unwrap_or(0)),
        None => (unsigned, 0),
    };
    let (int_part, frac_part) = mantissa.split_once('.').unwrap_or((mantissa, ""));
    let mut combined = String::with_capacity(int_part.len() + frac_part.len());
    combined.push_str(int_part);
    combined.push_str(frac_part);
    let trimmed_start = combined.trim_start_matches('0');
    let lead_zeros = combined.len() - trimmed_start.len();
    let digits = trimmed_start.trim_end_matches('0').to_owned();
    let int_len = i32::try_from(int_part.len()).unwrap_or(i32::MAX);
    let lead = i32::try_from(lead_zeros).unwrap_or(i32::MAX);
    let exp = raw_exp + int_len - 1 - lead;
    (negative, digits, exp)
}

fn format_scientific(sign: &str, digits: &str, exp: i32) -> String {
    let mut out = String::with_capacity(digits.len() + 8);
    out.push_str(sign);
    out.push_str(&digits[..1]);
    if digits.len() > 1 {
        out.push('.');
        out.push_str(&digits[1..]);
    }
    let exp_sign = if exp >= 0 { '+' } else { '-' };
    let exp_abs = exp.unsigned_abs();
    out.push('e');
    out.push(exp_sign);
    if exp_abs < 10 {
        out.push('0');
    }
    out.push_str(&exp_abs.to_string());
    out
}

fn format_decimal(sign: &str, digits: &str, exp: i32) -> String {
    let mut out = String::with_capacity(digits.len() + 8);
    out.push_str(sign);
    if exp < 0 {
        out.push_str("0.");
        let zeros = usize::try_from(-(exp + 1)).unwrap_or(0);
        out.extend(std::iter::repeat_n('0', zeros));
        out.push_str(digits);
        return out;
    }
    let dp = usize::try_from(exp + 1).unwrap_or(0);
    if dp >= digits.len() {
        out.push_str(digits);
        out.extend(std::iter::repeat_n('0', dp - digits.len()));
    } else {
        out.push_str(&digits[..dp]);
        out.push('.');
        out.push_str(&digits[dp..]);
    }
    out
}
