mod client;
mod crypto;
mod proto;
mod runner;
mod secret;
mod wire;

pub use client::{Client, ClientError};
pub use runner::{COLLECTOR_ROLE, GameClient, RunError, Runner, verify_session};
pub use wire::{BorderQuery, BorderResponse, CatalogResponse};

#[cfg(test)]
mod tests;
