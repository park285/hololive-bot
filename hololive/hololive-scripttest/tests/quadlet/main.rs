#![allow(
    clippy::literal_string_with_formatting_args,
    reason = "test scripts embed bash parameter expansions such as ${1:-}"
)]
#![expect(
    clippy::disallowed_types,
    reason = "the quadlet tests run cp, ln and the system quadlet generator as fixtures"
)]

#[cfg(test)]
mod coordinated;
#[cfg(test)]
mod fakes;
#[cfg(test)]
mod fixture;
#[cfg(test)]
mod opening;
#[cfg(test)]
mod single;
