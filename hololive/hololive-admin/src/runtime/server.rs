use std::sync::Arc;

use hololive_api_shared::alarmhttp;
use hololive_api_shared::officialidentity::Directory;
use hololive_api_shared::readiness::{Probe, postgres_check, responder, valkey_check};
use hololive_api_shared::scheduleposter::Store;
use hololive_schedule_poster::Metrics as PosterMetrics;
use hololive_shared::exposition::Gather;
use hololive_shared::httpserver::{Metrics, Router, RuntimeRoutes, Trust};
use hololive_shared::kakaoroom::DeliveryPauses;
use hololive_shared::metrics::Families;
use hololive_shared::xspaces;
use time::OffsetDateTime;
use tokio::sync::Notify;

use crate::api::{Collect, Deps, MemberChange, Mount, OnMemberChanged, RateLimit, mount};
use crate::config::AdminPlaneConfig;
use crate::dispatchops;
use crate::settings as adminsettings;

use super::{CardDataChange, Dependencies};

pub struct MountInput<'a> {
    pub deps: &'a Dependencies,
    pub directory: Arc<Directory>,
    pub alarms: Arc<alarmhttp::Client>,
    pub settings: Arc<adminsettings::Service>,
    pub applier: Arc<adminsettings::Applier>,
    pub x_spaces: Option<Arc<xspaces::Sessions>>,
    pub posters: Store,
    pub collect: Option<Collect>,
    pub rate_limit: RateLimit,
    pub roster_notify: Arc<Notify>,
}

pub fn mount_api(input: MountInput<'_>) -> Mount {
    let deps = input.deps;
    let on_changed = deps.on_card_data_changed.clone();
    let roster_notify = input.roster_notify;
    let on_member_changed: OnMemberChanged = Arc::new(move |change| {
        roster_notify.notify_one();
        if let MemberChange::Profile(member_id) = change
            && let Some(callback) = &on_changed
        {
            callback(CardDataChange::profile_member(member_id));
        }
    });
    let pool = deps.pool.clone();
    mount(
        Deps {
            pool: pool.clone(),
            directory: input.directory,
            alarms: input.alarms,
            acl: Arc::clone(&deps.acl),
            rooms: deps.iris_rooms.clone(),
            pauses: DeliveryPauses::new(pool.clone()),
            dispatch: dispatchops::Repository::new(pool),
            sessions: input.x_spaces,
            posters: input.posters,
            collect: input.collect,
            health: Arc::clone(&deps.health),
            settings: input.settings,
            applier: input.applier,
            streams: Arc::clone(&deps.holodex),
            on_member_changed: Some(on_member_changed),
            now: OffsetDateTime::now_utc,
        },
        input.rate_limit,
    )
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
    let probe = Probe::with_checks(
        "admin",
        vec![
            postgres_check(Some(deps.pool.clone())),
            valkey_check(Some(deps.valkey.clone())),
        ],
    );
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
