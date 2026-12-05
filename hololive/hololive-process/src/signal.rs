use std::io;

use signal_hook::low_level::emulate_default_handler;

const NAMESPACE_INIT_PID: u32 = 1;
const SIGNALED_EXIT_BASE: i32 = 128;

pub fn reraise(raised: i32) {
    if std::process::id() == NAMESPACE_INIT_PID {
        std::process::exit(SIGNALED_EXIT_BASE + raised);
    }
    if emulate_default_handler(raised).is_err() {
        std::process::exit(1);
    }
}

pub fn ignored(signal: i32) -> io::Result<bool> {
    let status = std::fs::read_to_string("/proc/self/status")?;
    let mask = status
        .lines()
        .find_map(|line| line.strip_prefix("SigIgn:"))
        .ok_or_else(|| io::Error::other("SigIgn is missing from /proc/self/status"))?;
    let mask = u64::from_str_radix(mask.trim(), 16).map_err(io::Error::other)?;
    let bit = u32::try_from(signal - 1).map_err(io::Error::other)?;
    Ok(mask
        .checked_shr(bit)
        .is_some_and(|shifted| shifted & 1 == 1))
}
