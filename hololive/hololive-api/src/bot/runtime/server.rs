use std::sync::Arc;
use std::sync::atomic::AtomicBool;

use hololive_shared::failure::{Context, Failure};
use hololive_shared::health::Health;
use hololive_shared::httpserver::{Bound, Extra, Metrics, Router, RuntimeRoutes, Trust};
use hololive_shared::postgres::Pool;
use hololive_shared::valkey::Valkey;
use http::request::Parts;

use super::webhook::{self, WebhookHandler};
use super::{imagehost, livepage, shortlink};
use crate::bot::durability::{OfficialImageRepository, Store};
use crate::bot::{collabmembers, livequery};
use crate::config::BotPlaneConfig;
use crate::officialidentity::Directory;
use crate::readiness::{Check, Probe, postgres_check, responder, valkey_check};

pub struct ServerInputs {
    pub config: BotPlaneConfig,
    pub pool: Pool,
    pub valkey: Valkey,
    pub durable: Store,
    pub images: Option<OfficialImageRepository>,
    pub health: Arc<Health>,
    pub webhook: Arc<WebhookHandler>,
    pub closing: Arc<AtomicBool>,
}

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
                let page_route =
                    livepage::extra(live_page(&inputs.pool), Arc::clone(&inputs.closing));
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

fn live_page(pool: &Pool) -> Arc<livepage::LivePage<livequery::Repository, collabmembers::Reader>> {
    Arc::new(livepage::LivePage::new(
        livequery::Repository::new(pool.clone()),
        collabmembers::Reader::new(pool.clone(), Arc::new(Directory::new(pool.clone()))),
    ))
}

fn durable_store_check(store: Store) -> Check {
    Check::new("durable_store", move || {
        let store = store.clone();
        async move { store.ping().await.is_ok() }
    })
}
