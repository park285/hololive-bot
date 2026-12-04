mod database;
mod migrations;
mod server;
mod template;
#[cfg(test)]
mod tests;

pub use database::TestDatabase;
pub use migrations::{
    Error, apply_migrations, apply_migrations_from, migrations_dir, read_migrations,
};
