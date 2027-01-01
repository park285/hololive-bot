use hololive_collector_core::collecterr::CollectError;
use hololive_shared::strictjson;
use serde::de::DeserializeOwned;

use super::super::limits::PROTOCOL_VERSION;
use crate::failure::protocol_mismatch;

pub trait Success: DeserializeOwned {
    fn protocol_version(&self) -> i16;
    fn validate(&self) -> Result<(), String>;
}

pub fn decode_success<T: Success>(payload: &[u8]) -> Result<T, CollectError> {
    let decoded: T = strictjson::decode(payload).map_err(|error| {
        protocol_mismatch(format!(
            "decode youtube.js helper success response: {error}"
        ))
    })?;
    if decoded.protocol_version() != PROTOCOL_VERSION {
        return Err(protocol_mismatch(
            "youtube.js helper success protocol version mismatch",
        ));
    }
    decoded.validate().map_err(protocol_mismatch)?;
    Ok(decoded)
}
