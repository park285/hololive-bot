use std::sync::Arc;
use std::sync::atomic::AtomicBool;

use hololive_api_shared::officialidentity::Directory;
use hololive_api_shared::readiness::{Check, Probe, postgres_check, responder, valkey_check};
use hololive_bot_commands::matcher::Matcher;
use hololive_bot_commands::{collabmembers, livequery};
use hololive_bot_durability::durability::{OfficialImageRepository, Store};
use hololive_shared::failure::{Context, Failure};
use hololive_shared::health::Health;
use hololive_shared::holodex;
use hololive_shared::httpserver::{Bound, Extra, Metrics, Router, RuntimeRoutes, Trust};
use hololive_shared::postgres::Pool;
use hololive_shared::valkey::Valkey;
use http::request::Parts;

use super::streampage::StreamPages;
use super::webhook::{self, WebhookHandler};
use super::{imagehost, shortlink};
use crate::bot::orchestration::Shared;
use crate::config::BotPlaneConfig;

pub struct ServerInputs {
    pub config: BotPlaneConfig,
    pub pool: Pool,
    pub valkey: Valkey,
    pub holodex: Arc<holodex::Provider>,
    pub durable: Store,
    pub images: Option<OfficialImageRepository>,
    pub health: Arc<Health>,
    pub webhook: Arc<WebhookHandler>,
    pub closing: Arc<AtomicBool>,
}

type ProdStreamPages =
    StreamPages<livequery::Repository, Shared<holodex::Provider>, collabmembers::Reader, Matcher>;

pub fn bind_servers(inputs: &ServerInputs, metrics: Metrics) -> Result<Bound, Failure> {
    let probe = Probe::with_checks(
        "bot",
        vec![
            postgres_check(Some(inputs.pool.clone())),
            durable_store_check(inputs.durable.clone()),
            valkey_check(Some(inputs.valkey.clone())),
        ],
    );
    let internal_ready = responder(probe, Arc::clone(&inputs.health), true);
    let webhook_route =
        webhook::extra_route(Arc::clone(&inputs.webhook), Arc::clone(&inputs.closing));
    let shortlink_route = shortlink::extra(Arc::clone(&inputs.closing));
    let combined_extra: Extra =
        Arc::new(move |parts: &Parts| shortlink_route(parts).or_else(|| webhook_route(parts)));
    let skip_log_paths = vec!["/l/*".to_owned(), "/i/*".to_owned()];
    let router = Router::runtime(
        Arc::clone(&inputs.health),
        metrics.clone(),
        RuntimeRoutes {
            api_key: inputs.config.server.api_key.clone(),
            gzip: false,
            skip_log_paths: skip_log_paths.clone(),
            ready: None,
            internal_ready: Some(internal_ready),
            extra: Some(combined_extra),
            internal: None,
            trust: Trust::RemoteAddrOnly,
        },
    );
    let short_link_router = (!inputs.config.server.short_link_addr.trim().is_empty()).then(|| {
        let shortlink_route = shortlink::extra(Arc::clone(&inputs.closing));
        let public: Extra = match inputs.images.clone() {
            Some(images) => {
                let image_route = imagehost::extra(images, Arc::clone(&inputs.closing));
                let page_route = stream_pages(inputs).route(Arc::clone(&inputs.closing));
                Arc::new(move |parts: &Parts| {
                    shortlink_route(parts)
                        .or_else(|| image_route(parts))
                        .or_else(|| page_route(parts))
                })
            }
            None => shortlink_route,
        };
        Router::extra_only(public, &skip_log_paths)
    });
    Bound::bind_with_short_link(&inputs.config.server, router, metrics, short_link_router)
        .context("bind bot HTTP servers")
}

fn stream_pages(inputs: &ServerInputs) -> ProdStreamPages {
    let directory = Arc::new(Directory::new(inputs.pool.clone()));
    StreamPages::new(
        livequery::Repository::new(inputs.pool.clone()),
        Shared(Arc::clone(&inputs.holodex)),
        collabmembers::Reader::new(inputs.pool.clone(), Arc::clone(&directory)),
        Matcher::new(directory),
    )
}

fn durable_store_check(store: Store) -> Check {
    Check::new("durable_store", move || {
        let store = store.clone();
        async move { store.ping().await.is_ok() }
    })
}
