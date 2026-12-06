use std::path::PathBuf;

use envutil::Env;
use hololive_shared::failure::Failure;
use hololive_shared::settings::Strict;

const SCHEDULE_POSTER: &str = "SCHEDULE_POSTER_GEMINI_API_KEY_FILE";
const BROADCAST_TYPE: &str = "BROADCAST_TYPE_GEMINI_API_KEY_FILE";

#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct Settings {
    pub schedule_poster_key_file: Option<PathBuf>,
    pub broadcast_type_key_file: Option<PathBuf>,
}

impl Settings {
    pub fn from_env(env: &Env) -> Result<Self, Failure> {
        let mut strict = Strict::new(env);
        let schedule_poster = strict.raw(SCHEDULE_POSTER);
        let broadcast_type = strict.raw(BROADCAST_TYPE);
        strict
            .finish("load gemini api key files")
            .map_err(|error| Failure::wrap("load gemini api key files", error))?;
        let path = |raw: String| (!raw.is_empty()).then(|| PathBuf::from(raw));
        Ok(Self {
            schedule_poster_key_file: path(schedule_poster),
            broadcast_type_key_file: path(broadcast_type),
        })
    }
}
