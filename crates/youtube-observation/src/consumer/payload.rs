use hololive_model::contracts::sourceobservation::ObservationError;
use hololive_shared::strictjson;
use serde::de::DeserializeOwned;

use super::super::error::Error;
use super::super::observation::Observation;

pub(super) fn decode<T: DeserializeOwned>(
    observation: &Observation,
    action: &'static str,
) -> Result<T, Error> {
    strictjson::decode(observation.payload().as_bytes())
        .map_err(|source| Error::Decode { action, source })
}

pub(super) const fn envelope(action: &'static str) -> impl Fn(ObservationError) -> Error {
    move |source| Error::Envelope { action, source }
}
