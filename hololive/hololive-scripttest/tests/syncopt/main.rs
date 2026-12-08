#![allow(
    clippy::literal_string_with_formatting_args,
    reason = "test scripts embed bash parameter expansions such as ${1:-}"
)]
#![expect(
    clippy::disallowed_types,
    reason = "the sync tests run git, cp, chmod, podman and python3 as fixtures"
)]

#[cfg(test)]
mod exec_tree_ownership;
#[cfg(test)]
mod sync_application;
#[cfg(test)]
mod sync_fixture;
#[cfg(test)]
mod sync_full;
#[cfg(test)]
mod sync_guards;
