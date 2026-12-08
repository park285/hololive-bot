#![allow(
    clippy::literal_string_with_formatting_args,
    reason = "test scripts embed bash parameter expansions such as ${1:-}"
)]

#[cfg(test)]
mod daily_rollup;
#[cfg(test)]
mod remote_sync_main_logs;
#[cfg(test)]
mod stream_mirror;
