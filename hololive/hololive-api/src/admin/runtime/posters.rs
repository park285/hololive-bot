use std::path::Path;
use std::sync::Arc;

use envutil::Env;
use hololive_shared::failure::{Context, Failure};
use hololive_shared::holodex;
use hololive_shared::postgres::Pool;

use crate::admin::scheduleposter::{
    BASE_URL_ENV, ConfigError, Deps, Members, Service, load_config,
};
use crate::config::AdminPlaneConfig;
use crate::gemini;
use crate::scheduleposter::{ChangeTarget, Store};

use super::{CardDataChange, OnCardDataChanged};

pub type BuiltPosters = (Store, Option<Service>);

pub struct PosterBuildInput {
    pub members: Members,
    pub on_changed: Option<OnCardDataChanged>,
}

pub fn build_schedule_posters(
    config: &AdminPlaneConfig,
    env: &Env,
    pool: Pool,
    input: PosterBuildInput,
) -> Result<BuiltPosters, Failure> {
    let mut store = Store::new(pool);
    if let Some(callback) = input.on_changed {
        store = store.on_changed(move |target| {
            callback(map_change_target(target));
        });
    }
    let service = build_schedule_poster_service(config, env, store.clone(), input.members)?;
    Ok((store, service))
}

pub fn build_schedule_poster_service(
    config: &AdminPlaneConfig,
    env: &Env,
    store: Store,
    members: Members,
) -> Result<Option<Service>, Failure> {
    let poster_config = match load_config(&config.schedule_poster_config_file) {
        Ok(cfg) => cfg,
        Err(ConfigError::Disabled) => return Ok(None),
        Err(error) => return Err(Failure::wrap("load schedule poster config", error)),
    };
    let adc_settings =
        gemini::adc::Settings::from_env(env).context("load schedule poster ADC settings")?;
    let account = gemini::adc::ServiceAccount::load(&adc_settings.credentials_file)
        .map_err(|error| Failure::wrap("load schedule poster service account", error))?;
    let tokens = Arc::new(
        gemini::adc::TokenSource::new(account)
            .map_err(|error| Failure::wrap("create schedule poster token source", error))?,
    );
    let tls = holodex::platform_tls()
        .map_err(|error| Failure::wrap("build schedule poster TLS config", error))?;
    let http = reqwest::Client::builder()
        .tls_backend_preconfigured(tls)
        .build()
        .map_err(|error| Failure::wrap("build schedule poster HTTP client", error))?;
    let vertex_base_url = env
        .get(BASE_URL_ENV)
        .map(|raw| raw.trim().to_owned())
        .filter(|raw| !raw.is_empty());
    let decisions = load_gemini_client(&config.schedule_poster_gemini_key_file)?;
    let service = Service::new(
        poster_config,
        Deps {
            store,
            http,
            tokens,
            vertex_base_url,
            decisions,
            members,
        },
    )
    .map_err(|error| Failure::wrap("create schedule poster service", error))?;
    Ok(Some(service))
}

pub fn map_change_target(target: ChangeTarget) -> CardDataChange {
    match target {
        ChangeTarget::All => CardDataChange::all(),
        ChangeTarget::Channel(channel_id) => CardDataChange::schedule(channel_id, 0),
        ChangeTarget::Member(member_id) => CardDataChange::schedule(String::new(), member_id),
    }
}

fn load_gemini_client(key_file: &str) -> Result<Option<gemini::Client>, Failure> {
    let trimmed = key_file.trim();
    if trimmed.is_empty() {
        return Ok(None);
    }
    let key = gemini::load_api_key(Path::new(trimmed))
        .map_err(|error| Failure::wrap("load schedule poster gemini api key", error))?;
    let client = gemini::Client::new(key)
        .map_err(|error| Failure::wrap("create schedule poster gemini client", error))?;
    Ok(Some(client))
}
