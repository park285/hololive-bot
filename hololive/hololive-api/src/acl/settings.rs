use envutil::Env;
use hololive_shared::failure::Failure;
use hololive_shared::settings::comma_separated;

use super::Mode;

const ROOMS: &str = "KAKAO_ROOMS";
const ENABLED: &str = "KAKAO_ACL_ENABLED";
const MODE: &str = "KAKAO_ACL_MODE";

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Settings {
    pub rooms: Vec<String>,
    pub enabled: bool,
    pub mode: Mode,
}

impl Settings {
    pub fn from_env(env: &Env) -> Result<Self, Failure> {
        let rooms = comma_separated(&text(env, ROOMS)?.unwrap_or_default());
        let enabled = enabled(env)?;
        let mode = match text(env, MODE)? {
            None => Mode::Whitelist,
            Some(raw) => {
                Mode::parse(&raw).ok_or_else(|| Failure::new(format!("invalid {MODE}: {raw:?}")))?
            }
        };
        if rooms.is_empty() {
            return Err(Failure::new(format!("{ROOMS} is required")));
        }
        Ok(Self {
            rooms,
            enabled,
            mode,
        })
    }
}

fn text(env: &Env, key: &str) -> Result<Option<String>, Failure> {
    env.var_os(key)
        .map(|raw| {
            raw.to_str()
                .map(str::to_owned)
                .ok_or_else(|| Failure::new(format!("{key} must be valid UTF-8")))
        })
        .transpose()
}

fn enabled(env: &Env) -> Result<bool, Failure> {
    let Some(raw) = text(env, ENABLED)? else {
        return Ok(true);
    };
    if raw.trim().is_empty() {
        return Err(Failure::new(format!("{ENABLED} must not be empty")));
    }
    env.bool(ENABLED)
        .map(|value| value.unwrap_or(true))
        .map_err(|error| Failure::wrap("read bool env", error))
}
