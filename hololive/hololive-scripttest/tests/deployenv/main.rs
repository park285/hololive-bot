#![allow(
    clippy::literal_string_with_formatting_args,
    reason = "test scripts embed bash parameter expansions such as ${1:-}"
)]

#[cfg(test)]
mod bot_env_loader;
#[cfg(test)]
mod collector_slots;
#[cfg(test)]
mod compose_env;
#[cfg(test)]
mod compose_services;
#[cfg(test)]
mod healthcheck;
#[cfg(test)]
mod public_bind_mounts;
#[cfg(test)]
mod quic_udp_buffer;
#[cfg(test)]
mod source_revision;
#[cfg(test)]
mod youtubejs_node_version;
