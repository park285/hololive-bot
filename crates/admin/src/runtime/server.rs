use std::sync::Arc;

use hololive_http::exposition::Gather;
use hololive_http::httpserver::{Metrics, Router, RuntimeRoutes, Trust};
use hololive_http::readiness::{Identity, Probe, postgres_check, responder, valkey_check};
use hololive_schedule_poster::Metrics as PosterMetrics;
use hololive_shared::metrics::Families;
use tokio::sync::Notify;

use crate::api::{MemberChange, Mount, OnMemberChanged, RateLimit};
use crate::config::AdminPlaneConfig;

use super::dependencies::{CardDataChange, Dependencies};

pub fn member_changed(deps: &Dependencies, roster_notify: Arc<Notify>) -> OnMemberChanged {
    let on_changed = deps.on_card_data_changed.clone();
    Arc::new(move |change| {
        roster_notify.notify_one();
        if let MemberChange::Profile(member_id) = change
            && let Some(callback) = &on_changed
        {
            callback(CardDataChange::ProfileMember(member_id));
        }
    })
}

pub fn metrics_gatherer(
    rate_limit: RateLimit,
    poster_metrics: Option<Arc<PosterMetrics>>,
) -> Gather {
    Arc::new(move |mut families: Families| {
        let rate_limit = rate_limit.clone();
        let poster = poster_metrics.clone();
        Box::pin(async move {
            rate_limit.export(&mut families);
            if let Some(poster) = poster {
                poster.export(&mut families);
            }
            families
        })
    })
}

pub fn build_router(
    config: &AdminPlaneConfig,
    deps: &Dependencies,
    mounted: Mount,
    metrics: Metrics,
) -> Router {
    let probe = Probe {
        identity: Identity::Plane("admin"),
        checks: vec![
            postgres_check(deps.pool.clone()),
            valkey_check(deps.valkey.clone()),
        ],
    };
    let internal_ready = responder(probe, Arc::clone(&deps.health), true);
    Router::runtime(
        Arc::clone(&deps.health),
        metrics,
        RuntimeRoutes {
            api_key: config.server.api_key.clone(),
            gzip: true,
            skip_log_paths: vec!["/metrics".to_owned()],
            ready: None,
            internal_ready: Some(internal_ready),
            extra: Some(mounted.redirects),
            internal: Some(mounted.internal),
            trust: Trust::RemoteAddrOnly,
        },
    )
}
