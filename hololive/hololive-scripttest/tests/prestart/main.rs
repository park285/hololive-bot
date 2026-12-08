#![allow(
    clippy::literal_string_with_formatting_args,
    reason = "test scripts embed bash parameter expansions such as ${1:-}"
)]
#![expect(
    clippy::disallowed_types,
    reason = "the prestart tests run jq and the system quadlet generator as fixtures"
)]

#[cfg(test)]
mod admin_bind;
#[cfg(test)]
mod fixture;
#[cfg(test)]
mod offline_capacity;
#[cfg(test)]
mod origins;
#[cfg(test)]
mod postgres_prestart;
#[cfg(test)]
mod render_env;
