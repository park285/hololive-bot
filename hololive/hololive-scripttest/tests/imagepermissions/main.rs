#![allow(
    clippy::literal_string_with_formatting_args,
    reason = "test scripts embed bash parameter expansions such as ${1:-}"
)]

#[cfg(test)]
mod image_runtime_tree;
