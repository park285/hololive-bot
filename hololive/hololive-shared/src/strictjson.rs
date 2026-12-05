mod objects;
#[cfg(test)]
mod tests;

use jsonv::{Numbers, Syntax};
use serde::de::{DeserializeOwned, Error as _};

pub const GO_SYNTAX: Syntax = Syntax {
    max_depth: 128,
    numbers: Numbers::Unbounded,
};

pub fn decode<T: DeserializeOwned>(bytes: &[u8]) -> Result<T, serde_json::Error> {
    let text = std::str::from_utf8(bytes).map_err(serde_json::Error::custom)?;
    GO_SYNTAX
        .validate(text)
        .map_err(serde_json::Error::custom)?;
    let mut deserializer = serde_json::Deserializer::from_str(text);
    let value = T::deserialize(objects::Objects(&mut deserializer))?;
    deserializer.end()?;
    Ok(value)
}
