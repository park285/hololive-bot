use std::num::NonZeroU64;

use hololive_shared::metrics::Families;

use crate::exposition::process::{Snapshot, Sources};

const STAT: &str = "4242 (holo (bot) x) S 1 4242 4242 0 -1 4194560 900 0 0 0 250 75 0 0 20 0 9 0 12345 1048576000 5000 18446744073709551615";
const STATUS: &str = "Name:\tholo\nVmRSS:\t   20480 kB\nThreads:\t9\n";
const LIMITS: &str = "Limit                     Soft Limit           Hard Limit           Units\nMax open files            1024                 524288               files\nMax address space         unlimited            unlimited            bytes\n";
const NETSTAT: &str =
    "TcpExt: SyncookiesSent\nTcpExt: 0\nIpExt: InNoRoutes InOctets OutOctets\nIpExt: 0 900 700\n";
const SYSTEM_STAT: &str = "cpu  1 2 3\nbtime 1700000000\nprocesses 9\n";

#[test]
fn proc_files_map_to_go_process_collector_values() {
    let snapshot = Snapshot::parse(&Sources {
        stat: STAT,
        status: STATUS,
        limits: LIMITS,
        netstat: NETSTAT,
        system_stat: SYSTEM_STAT,
        open_fds: Some(12),
    });
    assert_eq!(
        snapshot,
        Snapshot {
            cpu_seconds: Some(3.25),
            start_time_seconds: Some(1_700_000_123.45),
            virtual_memory_bytes: Some(1_048_576_000),
            resident_memory_bytes: Some(20_971_520),
            open_fds: Some(12),
            max_fds: Some(1024),
            virtual_memory_max_bytes: Some(u64::MAX),
            network_receive_bytes: Some(900),
            network_transmit_bytes: Some(700),
        }
    );
    let scaled = Snapshot::parse_with_hz(
        &Sources {
            stat: STAT,
            status: STATUS,
            limits: LIMITS,
            netstat: NETSTAT,
            system_stat: SYSTEM_STAT,
            open_fds: Some(12),
        },
        NonZeroU64::new(250),
    );
    assert_eq!(scaled.cpu_seconds, Some(1.3));
    assert_eq!(scaled.start_time_seconds, Some(1_700_000_049.38));
    let unknown_hz = Snapshot::parse_with_hz(
        &Sources {
            stat: STAT,
            status: STATUS,
            limits: LIMITS,
            netstat: NETSTAT,
            system_stat: SYSTEM_STAT,
            open_fds: Some(12),
        },
        None,
    );
    assert_eq!(unknown_hz.cpu_seconds, None);
    assert_eq!(unknown_hz.start_time_seconds, None);
}

#[test]
fn missing_proc_files_omit_their_series() {
    let snapshot = Snapshot::parse(&Sources {
        stat: "",
        status: "",
        limits: "",
        netstat: "",
        system_stat: "",
        open_fds: None,
    });
    assert_eq!(snapshot, Snapshot::default());
    let mut families = Families::default();
    snapshot.record(&mut families);
    assert_eq!(families.render(), Vec::<u8>::new());
}

#[tokio::test]
async fn live_process_reports_every_go_process_family() {
    let mut families = Families::default();
    Snapshot::load().await.record(&mut families);
    let text = String::from_utf8(families.render()).expect("utf-8");
    for name in [
        "process_cpu_seconds_total counter",
        "process_max_fds gauge",
        "process_open_fds gauge",
        "process_resident_memory_bytes gauge",
        "process_start_time_seconds gauge",
        "process_virtual_memory_bytes gauge",
        "process_virtual_memory_max_bytes gauge",
    ] {
        assert!(
            text.contains(&format!("# TYPE {name}\n")),
            "{name} missing in {text}"
        );
    }
}
