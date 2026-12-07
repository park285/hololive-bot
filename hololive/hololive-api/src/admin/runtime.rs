use std::future::Future;
use std::net::SocketAddr;
use std::pin::Pin;
use std::sync::Arc;

use envutil::Env;
use hololive_shared::failure::{Context, Failure};
use hololive_shared::health::Health;
use hololive_shared::holodex;
use hololive_shared::httpserver;
use hololive_shared::member::Roster;
use hololive_shared::panicguard;
use hololive_shared::postgres::Pool;
use hololive_shared::valkey::Valkey;
use tokio::sync::{Notify, watch};
use tokio::task::JoinSet;
use tokio::time::Instant;
use tokio_util::sync::CancellationToken;

use crate::acl::Acl;
use crate::admin::api::RateLimit;
use crate::admin::scheduleposter as poster;
use crate::admin::settings as adminsettings;
use crate::config::AdminPlaneConfig;
use crate::officialidentity::Directory;

pub mod foundation;
pub mod posters;
pub mod server;
pub mod tasks;
#[cfg(test)]
mod tests;

#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct CardDataChange {
    pub all: bool,
    pub schedule_channel_id: String,
    pub schedule_member_id: i32,
    pub profile_member_id: i32,
    pub profile_channel_ids: Vec<String>,
}

impl CardDataChange {
    pub fn all() -> Self {
        Self {
            all: true,
            ..Self::default()
        }
    }

    pub fn schedule(channel_id: String, member_id: i32) -> Self {
        Self {
            schedule_channel_id: channel_id,
            schedule_member_id: member_id,
            ..Self::default()
        }
    }

    pub fn profile_member(member_id: i32) -> Self {
        Self {
            profile_member_id: member_id,
            ..Self::default()
        }
    }

    pub fn profile_channels(channel_ids: Vec<String>) -> Self {
        Self {
            profile_channel_ids: channel_ids,
            ..Self::default()
        }
    }
}

pub type OnCardDataChanged = Arc<dyn Fn(CardDataChange) + Send + Sync>;

pub struct Dependencies {
    pub pool: Pool,
    pub valkey: Valkey,
    pub acl: Arc<Acl>,
    pub holodex: Arc<holodex::Provider>,
    pub iris_rooms: Option<iris_client::Client>,
    pub health: Arc<Health>,
    pub on_card_data_changed: Option<OnCardDataChanged>,
}

pub struct AdminRuntime {
    pub config: AdminPlaneConfig,
    bound: httpserver::Bound,
    addr: SocketAddr,
    photo_sync: Option<tasks::AdminPhotoSync>,
    schedule_poster: Option<poster::Service>,
    roster_bridge: tasks::RosterBridge,
}

impl AdminRuntime {
    pub const fn addr(&self) -> SocketAddr {
        self.addr
    }

    pub fn start(self) -> RunningAdminRuntime {
        let shutdown_token = CancellationToken::new();
        let mut tasks = JoinSet::new();
        spawn_guarded(
            &mut tasks,
            "admin-roster-bridge",
            Box::pin(self.roster_bridge.run(shutdown_token.clone())),
        );
        if let Some(photo_sync) = self.photo_sync {
            spawn_guarded(
                &mut tasks,
                "admin-photo-sync",
                Box::pin(photo_sync.run_owned(shutdown_token.clone())),
            );
        }
        if let Some(poster_service) = self.schedule_poster {
            spawn_guarded(
                &mut tasks,
                "admin-schedule-poster",
                Box::pin(poster_service.run_owned(shutdown_token.clone())),
            );
        }
        let http = self.bound.start();
        RunningAdminRuntime {
            shutdown_token,
            tasks,
            http,
        }
    }
}

type Job = Pin<Box<dyn Future<Output = ()> + Send>>;

fn spawn_guarded(tasks: &mut JoinSet<()>, name: &'static str, job: Job) {
    tasks.spawn(async move {
        let _ = panicguard::guard(name, job).await;
    });
}

pub struct RunningAdminRuntime {
    shutdown_token: CancellationToken,
    tasks: JoinSet<()>,
    http: httpserver::Running,
}

impl RunningAdminRuntime {
    pub async fn shutdown(mut self, deadline: Instant) -> Result<(), Failure> {
        self.shutdown_token.cancel();
        let http_res = self.http.shutdown(deadline).await;
        let tasks_ok = tokio::time::timeout_at(deadline, async {
            while self.tasks.join_next().await.is_some() {}
        })
        .await
        .is_ok();
        if !tasks_ok {
            self.tasks.abort_all();
            return Err(match http_res {
                Ok(()) => Failure::new("admin background tasks shutdown timed out"),
                Err(err) => err,
            });
        }
        http_res
    }
}

pub async fn build_admin_runtime(
    config: &AdminPlaneConfig,
    env: &Env,
    deps: Dependencies,
) -> Result<AdminRuntime, Failure> {
    if config.server.api_key.expose().trim().is_empty() {
        return Err(Failure::new(
            "API_SECRET_KEY is required for admin API runtime",
        ));
    }
    let directory = Arc::new(Directory::new(deps.pool.clone()));
    let (roster_tx, roster_rx) = watch::channel::<Option<Arc<Roster>>>(None);
    let roster_notify = Arc::new(Notify::new());
    let roster_bridge = tasks::RosterBridge::new(
        Arc::clone(&directory),
        roster_tx,
        Arc::clone(&roster_notify),
    );
    roster_bridge.seed().await;

    let (poster_store, poster_service) = posters::build_schedule_posters(
        config,
        env,
        deps.pool.clone(),
        posters::PosterBuildInput {
            members: roster_rx,
            on_changed: deps.on_card_data_changed.clone(),
        },
    )?;
    let bound = bind_http_runtime(
        config,
        &deps,
        &directory,
        HttpBindExtras {
            poster_store: &poster_store,
            poster_service: poster_service.as_ref(),
            roster_notify: &roster_notify,
        },
    )?;
    let addr = bound.h3_addr();
    let photo_sync = tasks::build_photo_sync(config, &deps, directory, roster_notify);

    Ok(AdminRuntime {
        config: config.clone(),
        bound,
        addr,
        photo_sync,
        schedule_poster: poster_service,
        roster_bridge,
    })
}

#[derive(Clone, Copy)]
struct HttpBindExtras<'a> {
    poster_store: &'a crate::scheduleposter::Store,
    poster_service: Option<&'a poster::Service>,
    roster_notify: &'a Arc<Notify>,
}

fn bind_http_runtime(
    config: &AdminPlaneConfig,
    deps: &Dependencies,
    directory: &Arc<Directory>,
    extras: HttpBindExtras<'_>,
) -> Result<httpserver::Bound, Failure> {
    let poster_store = extras.poster_store;
    let poster_service = extras.poster_service;
    let roster_notify = extras.roster_notify;
    let alarms = Arc::new(foundation::build_alarm_provider(config)?);
    let settings = Arc::new(foundation::build_settings(config)?);
    let applier = Arc::new(adminsettings::Applier::new(Some(Arc::clone(&alarms))));
    let x_spaces = foundation::load_x_spaces(deps.pool.clone(), &config.x_spaces_key_file)?;
    let rate_limit = RateLimit::sliding(&deps.valkey)
        .map_err(|error| Failure::wrap("build admin rate limit", error))?;
    let collect = poster_service.map(|svc| {
        let trigger = svc.trigger();
        Arc::new(move || trigger.request()) as crate::admin::api::Collect
    });
    let poster_metrics = poster_service.map(poster::Service::metrics);
    let mounted = server::mount_api(server::MountInput {
        deps,
        directory: Arc::clone(directory),
        alarms,
        settings,
        applier,
        x_spaces,
        posters: poster_store.clone(),
        collect,
        rate_limit,
        roster_notify: Arc::clone(roster_notify),
    });
    let metrics = server::build_metrics(&deps.pool, mounted.rate_limit.clone(), poster_metrics);
    let router = server::build_router(config, deps, mounted, metrics.clone());
    httpserver::Bound::bind(&config.server, router, metrics).context("bind admin API HTTP servers")
}
