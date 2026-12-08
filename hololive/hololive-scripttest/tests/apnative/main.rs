#![allow(
    clippy::literal_string_with_formatting_args,
    reason = "test scripts embed bash parameter expansions such as ${1:-}"
)]
#![expect(
    clippy::disallowed_types,
    reason = "signal tests start the cutover fixture themselves to signal its owner, worker and children"
)]

#[cfg(test)]
mod ap_host;
#[cfg(test)]
mod collector_wrapper;
#[cfg(test)]
mod completion_check;
#[cfg(test)]
mod cutover;
#[cfg(test)]
mod cutover_fixture;
#[cfg(test)]
mod cutover_host;
#[cfg(test)]
mod cutover_window;
#[cfg(test)]
mod journal;
#[cfg(test)]
mod native_deploy;
#[cfg(test)]
mod recover;
#[cfg(test)]
mod rollback_window;
