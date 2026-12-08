#![allow(
    clippy::literal_string_with_formatting_args,
    reason = "test scripts embed bash parameter expansions such as ${1:-}"
)]
#![expect(
    clippy::disallowed_types,
    reason = "the po-central fixtures run bash, sha256sum and manager clients directly, as the Go tests did"
)]

#[cfg(test)]
mod central;
#[cfg(test)]
mod fixture;
#[cfg(test)]
mod matrix;
#[cfg(test)]
mod matrix_central;
#[cfg(test)]
mod matrix_maintenance;
#[cfg(test)]
mod matrix_maintenance_resume;
#[cfg(test)]
mod matrix_setup;
#[cfg(test)]
mod matrix_staged;
#[cfg(test)]
mod staged_cli;
#[cfg(test)]
mod staged_cli_grants;
#[cfg(test)]
mod transfer;
