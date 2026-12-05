use hololive_shared::messagestrings::{
    self, MISC_ALARM_NO_STREAM, MISC_ALARM_NO_TITLE, MISC_VTUBER_FALLBACK, MessageStrings,
};
use hololive_shared::postgres::Pool;

use super::Error;

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Strings {
    pub vtuber_fallback: String,
    pub alarm_no_title: String,
    pub alarm_no_stream: String,
}

impl Strings {
    pub async fn load(pool: &Pool) -> Result<Self, Error> {
        let loaded = MessageStrings::load(pool).await.map_err(Error::Strings)?;
        Self::from_store(&loaded)
    }

    pub fn from_store(loaded: &MessageStrings) -> Result<Self, Error> {
        loaded
            .validate(&messagestrings::ALARM_WORKER_EGRESS)
            .map_err(Error::Strings)?;
        Ok(Self {
            vtuber_fallback: loaded.text(MISC_VTUBER_FALLBACK).to_owned(),
            alarm_no_title: loaded.text(MISC_ALARM_NO_TITLE).to_owned(),
            alarm_no_stream: loaded.text(MISC_ALARM_NO_STREAM).to_owned(),
        })
    }
}
