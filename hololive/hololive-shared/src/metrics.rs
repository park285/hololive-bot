#[cfg(test)]
mod tests;

use std::collections::BTreeMap;

use workercontract::{MetricFamily, MetricType};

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

#[derive(Clone, Copy, Debug, PartialEq, Eq, strum::IntoStaticStr)]
#[strum(const_into_str, serialize_all = "snake_case")]
pub enum Kind {
    Counter,
    Gauge,
    Histogram,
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
                family.kind.into_str(),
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
    if value.is_nan() {
        return "NaN".to_owned();
    }
    if value.is_infinite() {
        return if value > 0.0 { "+Inf" } else { "-Inf" }.to_owned();
    }
    let scientific = format!("{value:e}");
    let (mantissa, exponent) = scientific.split_once('e').unwrap_or((&scientific, "0"));
    let exponent = exponent.parse::<i32>().unwrap_or(0);
    if (-4..6).contains(&exponent) {
        value.to_string()
    } else {
        format!("{mantissa}e{exponent:+03}")
    }
}
