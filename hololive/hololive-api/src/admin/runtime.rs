use std::net::SocketAddr;
use std::sync::Arc;

use envutil::Env;
use hololive_shared::exposition::Gather;
use hololive_shared::failure::{Context, Failure};
use hololive_shared::health::Health;
use hololive_shared::holodex;
use hololive_shared::httpserver;
use hololive_shared::lifecycle::{Reporter, ShutdownReport, Supervisor, join_by};
use hololive_shared::member::Roster;
use hololive_shared::postgres::Pool;
use hololive_shared::valkey::Valkey;
use tokio::sync::{Notify, watch};
use tokio::task::JoinSet;
use tokio::time::Instant;
use tokio_util::sync::CancellationToken;

use crate::acl::Acl;
use crate::admin::api::{Mount, RateLimit};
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

    pub fn start(self, reporter: &Reporter) -> RunningAdminRuntime {
        let shutdown_token = CancellationToken::new();
        let supervisor = Supervisor::new(&shutdown_token, reporter);
        let mut tasks = JoinSet::new();
        let roster_bridge = self.roster_bridge;
        let stop = shutdown_token.clone();
        supervisor.spawn(&mut tasks, "admin-roster-bridge", async move {
            roster_bridge.run(stop).await;
            Ok(())
        });
        if let Some(photo_sync) = self.photo_sync {
            let stop = shutdown_token.clone();
            supervisor.spawn(&mut tasks, "admin-photo-sync", async move {
                photo_sync.run_owned(stop).await;
                Ok(())
            });
        }
        if let Some(poster_service) = self.schedule_poster {
            let loops = Supervisor::new(&shutdown_token, reporter);
            supervisor.spawn(&mut tasks, "admin-schedule-poster", async move {
                poster_service.run_owned(loops).await;
                Ok(())
            });
        }
        let http = self.bound.start();
        RunningAdminRuntime {
            shutdown_token,
            tasks,
            http,
        }
    }
}

pub struct RunningAdminRuntime {
    shutdown_token: CancellationToken,
    tasks: JoinSet<()>,
    http: httpserver::Running,
}

impl RunningAdminRuntime {
    pub async fn shutdown(self, deadline: Instant) -> ShutdownReport {
        let Self {
            shutdown_token,
            mut tasks,
            http,
        } = self;
        shutdown_token.cancel();
        let (http_res, tasks_ok) =
            tokio::join!(http.shutdown(deadline), join_by(&mut tasks, deadline));
        let mut errors = Vec::new();
        if !tasks_ok {
            errors.push(Failure::new("admin background tasks shutdown timed out"));
        }
        ShutdownReport {
            joined: http_res.is_ok(),
            errors: http_res.err().into_iter().chain(errors).collect(),
        }
    }
}

pub struct AdminPlane {
    config: AdminPlaneConfig,
    deps: Dependencies,
    mounted: Mount,
    photo_sync: Option<tasks::AdminPhotoSync>,
    schedule_poster: Option<poster::Service>,
    roster_bridge: tasks::RosterBridge,
}

impl AdminPlane {
    pub async fn build(
        config: &AdminPlaneConfig,
        env: &Env,
        deps: Dependencies,
    ) -> Result<Self, Failure> {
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
        let mounted = mount_http(
            config,
            &deps,
            &directory,
            HttpMountExtras {
                poster_store: &poster_store,
                poster_service: poster_service.as_ref(),
                roster_notify: &roster_notify,
            },
        )?;
        let photo_sync = tasks::build_photo_sync(config, &deps, directory, roster_notify);

        Ok(Self {
            config: config.clone(),
            deps,
            mounted,
            photo_sync,
            schedule_poster: poster_service,
            roster_bridge,
        })
    }

    pub fn metrics_gatherer(&self) -> Gather {
        server::metrics_gatherer(
            self.mounted.rate_limit.clone(),
            self.schedule_poster.as_ref().map(poster::Service::metrics),
        )
    }

    pub fn bind_http(self, metrics: httpserver::Metrics) -> Result<AdminRuntime, Failure> {
        let router = server::build_router(&self.config, &self.deps, self.mounted, metrics.clone());
        let bound = httpserver::Bound::bind(&self.config.server, router, metrics)
            .context("bind admin API HTTP servers")?;
        let addr = bound.h3_addr();
        Ok(AdminRuntime {
            config: self.config,
            bound,
            addr,
            photo_sync: self.photo_sync,
            schedule_poster: self.schedule_poster,
            roster_bridge: self.roster_bridge,
        })
    }
}

#[derive(Clone, Copy)]
struct HttpMountExtras<'a> {
    poster_store: &'a crate::scheduleposter::Store,
    poster_service: Option<&'a poster::Service>,
    roster_notify: &'a Arc<Notify>,
}

fn mount_http(
    config: &AdminPlaneConfig,
    deps: &Dependencies,
    directory: &Arc<Directory>,
    extras: HttpMountExtras<'_>,
) -> Result<Mount, Failure> {
    let alarms = Arc::new(foundation::build_alarm_provider(config)?);
    let settings = Arc::new(foundation::build_settings(config)?);
    let applier = Arc::new(adminsettings::Applier::new(Some(Arc::clone(&alarms))));
    let x_spaces = foundation::load_x_spaces(deps.pool.clone(), &config.x_spaces_key_file)?;
    let rate_limit = RateLimit::sliding(&deps.valkey)
        .map_err(|error| Failure::wrap("build admin rate limit", error))?;
    let collect = extras.poster_service.map(|svc| {
        let trigger = svc.trigger();
        Arc::new(move || trigger.request()) as crate::admin::api::Collect
    });
    Ok(server::mount_api(server::MountInput {
        deps,
        directory: Arc::clone(directory),
        alarms,
        settings,
        applier,
        x_spaces,
        posters: extras.poster_store.clone(),
        collect,
        rate_limit,
        roster_notify: Arc::clone(extras.roster_notify),
    }))
}
