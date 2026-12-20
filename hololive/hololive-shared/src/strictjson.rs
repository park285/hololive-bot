mod objects;
#[cfg(test)]
mod tests;

use jsonv::Syntax;
use serde::de::{DeserializeOwned, Error as _};
use serde::{Deserialize, Deserializer};

pub const GO_SYNTAX: Syntax = Syntax {
    max_depth: 128,
    finite_numbers: false,
    require_all_struct_fields: false,
};

pub fn decode<T: DeserializeOwned>(bytes: &[u8]) -> Result<T, serde_json::Error> {
    let text = std::str::from_utf8(bytes).map_err(serde_json::Error::custom)?;
    GO_SYNTAX
        .validate(text)
        .map_err(serde_json::Error::custom)?;
    let mut deserializer = serde_json::Deserializer::from_str(text);
    let value = deserialize(&mut deserializer)?;
    deserializer.end()?;
    Ok(value)
}

pub fn deserialize<'de, T: Deserialize<'de>, D: Deserializer<'de>>(
    deserializer: D,
) -> Result<T, D::Error> {
    T::deserialize(objects::Objects(deserializer))
}
