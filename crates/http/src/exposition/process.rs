use std::fs;
use std::num::NonZeroU64;

use hololive_shared::metrics::{Families, Metric};
use hololive_shared::panicguard;

#[cfg(test)]
const TEST_USER_HZ: NonZeroU64 = NonZeroU64::new(100).expect("non-zero");
const KIBIBYTE: u64 = 1024;
const UNLIMITED: u64 = u64::MAX;
const PROCESS: [Metric<'static>; 9] = [
    Metric::counter(
        "process_cpu_seconds_total",
        "Total user and system CPU time spent in seconds.",
    ),
    Metric::gauge(
        "process_max_fds",
        "Maximum number of open file descriptors.",
    ),
    Metric::counter(
        "process_network_receive_bytes_total",
        "Number of bytes received by the process over the network.",
    ),
    Metric::counter(
        "process_network_transmit_bytes_total",
        "Number of bytes sent by the process over the network.",
    ),
    Metric::gauge("process_open_fds", "Number of open file descriptors."),
    Metric::gauge(
        "process_resident_memory_bytes",
        "Resident memory size in bytes.",
    ),
    Metric::gauge(
        "process_start_time_seconds",
        "Start time of the process since unix epoch in seconds.",
    ),
    Metric::gauge(
        "process_virtual_memory_bytes",
        "Virtual memory size in bytes.",
    ),
    Metric::gauge(
        "process_virtual_memory_max_bytes",
        "Maximum amount of virtual memory available in bytes.",
    ),
];

#[derive(Debug, Default, PartialEq)]
pub(super) struct Snapshot {
    pub cpu_seconds: Option<f64>,
    pub start_time_seconds: Option<f64>,
    pub virtual_memory_bytes: Option<u64>,
    pub resident_memory_bytes: Option<u64>,
    pub open_fds: Option<u64>,
    pub max_fds: Option<u64>,
    pub virtual_memory_max_bytes: Option<u64>,
    pub network_receive_bytes: Option<u64>,
    pub network_transmit_bytes: Option<u64>,
}

pub(super) struct Sources<'a> {
    pub stat: &'a str,
    pub status: &'a str,
    pub limits: &'a str,
    pub netstat: &'a str,
    pub system_stat: &'a str,
    pub open_fds: Option<u64>,
}

impl Snapshot {
    pub(super) async fn load() -> Self {
        panicguard::offload("process-metrics", Self::read)
            .await
            .unwrap_or_default()
    }

    fn read() -> Self {
        let read = |path: &str| fs::read_to_string(path).unwrap_or_default();
        let (stat, status, limits, netstat, system_stat) = (
            read("/proc/self/stat"),
            read("/proc/self/status"),
            read("/proc/self/limits"),
            read("/proc/self/net/netstat"),
            read("/proc/stat"),
        );
        let open_fds = fs::read_dir("/proc/self/fd")
            .ok()
            .map(|entries| u64::try_from(entries.count()).unwrap_or(u64::MAX));
        Self::parse_with_hz(
            &Sources {
                stat: &stat,
                status: &status,
                limits: &limits,
                netstat: &netstat,
                system_stat: &system_stat,
                open_fds,
            },
            NonZeroU64::new(rustix::param::clock_ticks_per_second()),
        )
    }

    #[cfg(test)]
    pub(super) fn parse(sources: &Sources<'_>) -> Self {
        Self::parse_with_hz(sources, Some(TEST_USER_HZ))
    }

    pub(super) fn parse_with_hz(sources: &Sources<'_>, user_hz: Option<NonZeroU64>) -> Self {
        let hz = user_hz.map(|value| seconds(value.get()));
        let stat = stat_fields(sources.stat);
        let field = |index: usize| {
            stat.as_ref()
                .and_then(|fields| fields.get(index)?.parse::<u64>().ok())
        };
        let boot = sources
            .system_stat
            .lines()
            .find_map(|line| line.strip_prefix("btime "))
            .and_then(|value| value.trim().parse::<u64>().ok());
        Self {
            cpu_seconds: field(11)
                .zip(field(12))
                .and_then(|(user, system)| user.checked_add(system))
                .zip(hz)
                .map(|(value, hz)| ticks(value, hz)),
            start_time_seconds: field(19)
                .zip(boot)
                .zip(hz)
                .map(|((start, boot), hz)| ticks(start, hz) + seconds(boot)),
            virtual_memory_bytes: field(20),
            resident_memory_bytes: kibibytes(sources.status, "VmRSS:"),
            open_fds: sources.open_fds,
            max_fds: soft_limit(sources.limits, "Max open files"),
            virtual_memory_max_bytes: soft_limit(sources.limits, "Max address space"),
            network_receive_bytes: ip_octets(sources.netstat, "InOctets"),
            network_transmit_bytes: ip_octets(sources.netstat, "OutOctets"),
        }
    }

    pub(super) fn record(&self, families: &mut Families) {
        for (metric, value) in PROCESS.into_iter().zip(self.values()) {
            if let Some(value) = value {
                families.add(metric, &[], value);
            }
        }
    }

    fn values(&self) -> [Option<f64>; 9] {
        let count = |value: Option<u64>| value.map(seconds);
        [
            self.cpu_seconds,
            count(self.max_fds),
            count(self.network_receive_bytes),
            count(self.network_transmit_bytes),
            count(self.open_fds),
            count(self.resident_memory_bytes),
            self.start_time_seconds,
            count(self.virtual_memory_bytes),
            count(self.virtual_memory_max_bytes),
        ]
    }
}

fn stat_fields(stat: &str) -> Option<Vec<&str>> {
    let (_, after_command) = stat.rsplit_once(')')?;
    Some(after_command.split_ascii_whitespace().collect())
}

fn ticks(value: u64, user_hz: f64) -> f64 {
    seconds(value) / user_hz
}

fn seconds(value: u64) -> f64 {
    let high = u32::try_from(value >> 32).unwrap_or(u32::MAX);
    let low = u32::try_from(value & u64::from(u32::MAX)).unwrap_or(u32::MAX);
    f64::from(high).mul_add(4_294_967_296.0, f64::from(low))
}

fn kibibytes(status: &str, key: &str) -> Option<u64> {
    let line = status.lines().find_map(|line| line.strip_prefix(key))?;
    let mut fields = line.split_ascii_whitespace();
    let amount: u64 = fields.next()?.parse().ok()?;
    (fields.next()? == "kB").then(|| amount.checked_mul(KIBIBYTE))?
}

fn soft_limit(limits: &str, name: &str) -> Option<u64> {
    let rest = limits.lines().find_map(|line| line.strip_prefix(name))?;
    match rest.split_ascii_whitespace().next()? {
        "unlimited" => Some(UNLIMITED),
        value => value.parse().ok(),
    }
}

fn ip_octets(netstat: &str, column: &str) -> Option<u64> {
    let mut rows = netstat
        .lines()
        .filter_map(|line| line.strip_prefix("IpExt:"));
    let names = rows.next()?;
    let values = rows.next()?;
    let index = names
        .split_ascii_whitespace()
        .position(|name| name == column)?;
    values.split_ascii_whitespace().nth(index)?.parse().ok()
}
