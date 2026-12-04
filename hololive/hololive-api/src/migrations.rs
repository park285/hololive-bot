use std::io;

use hololive_shared::migration::{self, File, LoadError};

type Embedded = (&'static str, &'static [u8]);

include!(concat!(env!("OUT_DIR"), "/migrations.rs"));

pub fn embedded() -> Result<Vec<File>, LoadError> {
    migration::load(|path| {
        EMBEDDED
            .iter()
            .find(|(name, _)| *name == path)
            .map(|(_, bytes)| bytes.to_vec())
            .ok_or_else(|| io::Error::from(io::ErrorKind::NotFound))
    })
}

#[cfg(test)]
mod tests;
