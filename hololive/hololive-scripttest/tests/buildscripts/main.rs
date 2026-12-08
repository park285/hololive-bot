#![allow(
    clippy::literal_string_with_formatting_args,
    reason = "test scripts embed bash parameter expansions such as ${1:-}"
)]

#[cfg(test)]
mod build_all;
#[cfg(test)]
mod dockerfile_workspace;
