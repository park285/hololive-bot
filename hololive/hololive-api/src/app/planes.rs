use std::future::Future;
use std::sync::Arc;

use envutil::Env;
use hololive_admin::runtime::{
    self as admin_runtime, AdminPlane, AdminRuntime, CardDataChange, OnCardDataChanged,
    RunningAdminRuntime,
};
use hololive_http::exposition::{Gather, Sources};
use hololive_http::httpserver;
use hololive_shared::failure::{Failure, render};
use hololive_shared::health::Health;
use hololive_shared::lifecycle::{Reporter, ShutdownReport};
use hololive_shared::metrics::Families;
use hololive_shared::panicguard;
use hololive_valkey::Signaler;
use hololive_youtube::runtime as youtube_runtime;
use tokio::task::JoinHandle;
use tokio::time::Instant;

use crate::bot::orchestration::ProdBot;
use crate::bot::runtime::{self as bot_runtime, BotPlane, BotRuntime, RunningBotRuntime};
use crate::config::RuntimeConfig;

use super::infra::Infrastructure;
use super::workers::build_registry;
use crate::shutdown::POOL_CLOSE_BUDGET;

pub struct AssembledPlanes {
    infra: Infrastructure,
    bot: BotRuntime,
    admin: AdminRuntime,
    youtube: youtube_runtime::Runtime,
}

impl AssembledPlanes {
    pub async fn build(
        config: &RuntimeConfig,
        env: &Env,
        health: &Arc<Health>,
        infra: Infrastructure,
    ) -> Result<Self, Failure> {
        let bot_plane = match Box::pin(BotPlane::build(
            &config.bot,
            env,
            bot_dependencies(&infra, health),
        ))
        .await
        {
            Ok(plane) => plane,
            Err(error) => {
                return Err(abandon(Failure::wrap("build bot plane", error), None, infra).await);
            }
        };
        let ctx = BuildCtx {
            config,
            env,
            health,
        };
        Box::pin(assemble_remaining(ctx, infra, bot_plane)).await
    }

    pub fn start(self, reporter: &Reporter) -> RunningPlanes {
        let runtime = self.youtube;
        let youtube = spawn_youtube(move |stop| runtime.run(stop), reporter.clone());
        tracing::info!(component = "youtube", "runtime component started");
        let admin = self.admin.start(reporter);
        tracing::info!(component = "admin", "runtime component started");
        let bot = self.bot.start(reporter);
        tracing::info!(component = "bot", "runtime component started");
        RunningPlanes {
            infra: self.infra,
            bot,
            admin,
            youtube,
        }
    }
}

pub(super) fn bot_dependencies(
    infra: &Infrastructure,
    health: &Arc<Health>,
) -> bot_runtime::Dependencies {
    bot_runtime::Dependencies {
        pool: infra.bot_pool.clone(),
        valkey: Arc::clone(&infra.valkey),
        acl: Arc::clone(&infra.acl),
        directory: Arc::clone(&infra.directory),
        holodex: Arc::clone(&infra.holodex),
        health: Arc::clone(health),
    }
}

pub(super) fn admin_dependencies(
    infra: &Infrastructure,
    health: &Arc<Health>,
    bot_plane: &BotPlane,
) -> admin_runtime::Dependencies {
    admin_runtime::Dependencies {
        pool: infra.admin_pool.clone(),
        valkey: (*infra.valkey).clone(),
        acl: Arc::clone(&infra.acl),
        directory: Arc::clone(&infra.directory),
        holodex: Arc::clone(&infra.holodex),
        iris_rooms: Some((*bot_plane.iris_client()).clone()),
        health: Arc::clone(health),
        on_card_data_changed: Some(card_data_callback(bot_plane.bot())),
    }
}

#[derive(Clone, Copy)]
struct BuildCtx<'a> {
    config: &'a RuntimeConfig,
    env: &'a Env,
    health: &'a Arc<Health>,
}

async fn assemble_remaining(
    ctx: BuildCtx<'_>,
    infra: Infrastructure,
    bot_plane: BotPlane,
) -> Result<AssembledPlanes, Failure> {
    let admin = match build_admin(ctx, &infra, &bot_plane).await {
        Ok(plane) => plane,
        Err(error) => {
            let error = Failure::wrap("build admin plane", error);
            return Err(abandon(error, Some(bot_plane), infra).await);
        }
    };
    let wakeup = Arc::new(Signaler::new(
        &infra.valkey,
        hololive_valkey::YOUTUBE_DELIVERY,
    ));
    let youtube = match build_youtube(ctx.config, ctx.health, &infra, Arc::clone(&wakeup)).await {
        Ok(runtime) => runtime,
        Err(error) => {
            drop(admin);
            return Err(abandon(error, Some(bot_plane), infra).await);
        }
    };
    Box::pin(finalize_planes(BuiltPlanes {
        config: ctx.config,
        infra,
        bot_plane,
        admin,
        youtube,
        wakeup,
    }))
    .await
}

struct BuiltPlanes<'a> {
    config: &'a RuntimeConfig,
    infra: Infrastructure,
    bot_plane: BotPlane,
    admin: AdminPlane,
    youtube: youtube_runtime::Runtime,
    wakeup: Arc<Signaler>,
}

impl BuiltPlanes<'_> {
    fn gatherers(&self) -> Vec<Gather> {
        vec![
            self.bot_plane.metrics_gatherer(),
            self.admin.metrics_gatherer(),
            youtube_gatherer(self.youtube.handle(), Arc::clone(&self.wakeup)),
        ]
    }
}

async fn finalize_planes(built: BuiltPlanes<'_>) -> Result<AssembledPlanes, Failure> {
    let gatherers = built.gatherers();
    let BuiltPlanes {
        config,
        infra,
        bot_plane,
        admin,
        youtube,
        ..
    } = built;
    let workers = match build_registry(
        &config.bot.api_worker_profile.loaded,
        bot_plane.worker_registrations(),
        youtube.handle().registration(),
    ) {
        Ok(workers) => workers,
        Err(error) => {
            drop((admin, youtube));
            let error = Failure::wrap("build worker registry", error);
            return Err(abandon(error, Some(bot_plane), infra).await);
        }
    };
    let metrics = build_metrics(&infra, gatherers, &workers.registry);
    let admin = match admin.bind_http(admin_metrics(&metrics)) {
        Ok(runtime) => runtime,
        Err(error) => {
            drop(youtube);
            let error = Failure::wrap("bind admin HTTP servers", error);
            return Err(abandon(error, Some(bot_plane), infra).await);
        }
    };
    let bot = match bot_plane.bind_http(metrics, workers.checker).await {
        Ok(runtime) => runtime,
        Err(error) => {
            drop((admin, youtube));
            let error = Failure::wrap("bind bot HTTP servers", error);
            return Err(abandon(error, None, infra).await);
        }
    };
    Ok(AssembledPlanes {
        infra,
        bot,
        admin,
        youtube,
    })
}

async fn abandon(error: Failure, bot_plane: Option<BotPlane>, infra: Infrastructure) -> Failure {
    let mut cleanup = Vec::new();
    if let Some(plane) = bot_plane
        && let Err(closed) = plane.close().await
    {
        cleanup.push(Failure::wrap("close bot plane", closed));
    }
    if let Err(closed) = infra.close(Instant::now() + super::SHUTDOWN_TIMEOUT).await {
        cleanup.push(Failure::wrap("close shared infrastructure", closed));
    }
    if cleanup.is_empty() {
        return error;
    }
    let mut lines = vec![render(&error)];
    lines.extend(cleanup.iter().map(|failure| render(failure)));
    Failure::new(lines.join("\n"))
}

async fn build_admin(
    ctx: BuildCtx<'_>,
    infra: &Infrastructure,
    bot_plane: &BotPlane,
) -> Result<AdminPlane, Failure> {
    let deps = admin_dependencies(infra, ctx.health, bot_plane);
    Box::pin(AdminPlane::build(&ctx.config.admin, ctx.env, deps)).await
}

async fn build_youtube(
    config: &RuntimeConfig,
    health: &Arc<Health>,
    infra: &Infrastructure,
    wakeup: Arc<Signaler>,
) -> Result<youtube_runtime::Runtime, Failure> {
    youtube_runtime::Runtime::build(
        youtube_runtime::Parts {
            pool: infra.youtube_pool.clone(),
            postgres_user: config.bot.postgres.user.clone(),
            health: Arc::clone(health),
            wakeup: Some(wakeup),
        },
        config.youtube.clone(),
    )
    .await
    .map_err(|error| Failure::wrap("build youtube plane", error))
}

fn build_metrics(
    infra: &Infrastructure,
    gatherers: Vec<Gather>,
    registry: &Arc<workercontract::Registry>,
) -> httpserver::Metrics {
    Sources {
        pools: vec![
            ("bot".to_owned(), infra.bot_pool.clone()),
            ("admin".to_owned(), infra.admin_pool.clone()),
            ("youtube_plane".to_owned(), infra.youtube_pool.clone()),
        ],
        workers: Some(Arc::clone(registry)),
        extra: gatherers,
    }
    .metrics()
}

fn admin_metrics(process: &httpserver::Metrics) -> httpserver::Metrics {
    httpserver::Metrics {
        exposition: Arc::clone(&process.exposition),
        workers: None,
    }
}

fn youtube_gatherer(handle: youtube_runtime::Handle, wakeup: Arc<Signaler>) -> Gather {
    Arc::new(move |mut families: Families| {
        let handle = handle.clone();
        let wakeup = Arc::clone(&wakeup);
        Box::pin(async move {
            handle.export(&mut families);
            wakeup.export(&mut families);
            hololive_holodex::export(&mut families);
            families
        })
    })
}

pub fn card_data_callback(bot: Arc<ProdBot>) -> OnCardDataChanged {
    Arc::new(move |change| dispatch_card_data_change(bot.as_ref(), &change))
}

pub fn dispatch_card_data_change(bot: &ProdBot, change: &CardDataChange) {
    match change {
        CardDataChange::All => bot.trigger_card_prerender(),
        CardDataChange::Schedule(channel_id) => bot.mark_schedule_channel_dirty(channel_id),
        CardDataChange::ProfileMember(member_id) => bot.mark_member_profile_dirty(*member_id, &[]),
        CardDataChange::ProfileChannels(channel_ids) => {
            bot.mark_member_profile_dirty(0, channel_ids);
        }
    }
}

pub(super) struct RunningYouTube {
    stop: youtube_runtime::Stop,
    join: JoinHandle<Option<Failure>>,
}

pub(super) fn spawn_youtube<Run, Running>(run: Run, reporter: Reporter) -> RunningYouTube
where
    Run: FnOnce(youtube_runtime::Stop) -> Running,
    Running: Future<Output = Result<(), youtube_runtime::Error>> + Send + 'static,
{
    let stop = youtube_runtime::Stop::default();
    let task_stop = stop.clone();
    let running = run(stop.clone());
    let join = tokio::spawn(async move {
        let failure = match Box::pin(panicguard::guard("youtube-plane", running)).await {
            Ok(Ok(())) if task_stop.is_stopped() => return None,
            Ok(Ok(())) => Failure::new("youtube plane runtime stopped before shutdown"),
            Ok(Err(error)) => Failure::wrap("youtube plane runtime", error),
            Err(panic_error) => Failure::wrap("youtube plane panicked", panic_error),
        };
        if task_stop.is_stopped() {
            return Some(failure);
        }
        reporter.report(failure);
        None
    });
    RunningYouTube { stop, join }
}

pub struct RunningPlanes {
    infra: Infrastructure,
    bot: RunningBotRuntime,
    admin: RunningAdminRuntime,
    youtube: RunningYouTube,
}

impl RunningPlanes {
    pub async fn shutdown(self, deadline: Instant) -> Result<(), Failure> {
        let iris = self.bot.iris_client();
        let planes_deadline = deadline
            .checked_sub(POOL_CLOSE_BUDGET)
            .unwrap_or_else(Instant::now)
            .max(Instant::now());
        let mut report = Box::pin(stop_planes(
            self.bot.shutdown(planes_deadline),
            self.admin.shutdown(planes_deadline),
            self.youtube,
            planes_deadline,
        ))
        .await;
        if !report.joined {
            report.errors.push(Failure::new(
                "shared infrastructure retained: plane resource users have not joined",
            ));
            return Failure::join(report.errors).map_or(Ok(()), Err);
        }
        iris.close().await;
        if let Err(error) = self.infra.close(deadline).await {
            report.errors.push(error);
        }
        Failure::join(report.errors).map_or(Ok(()), Err)
    }
}

pub(super) async fn stop_planes(
    bot: impl Future<Output = ShutdownReport>,
    admin: impl Future<Output = ShutdownReport>,
    youtube: RunningYouTube,
    deadline: Instant,
) -> ShutdownReport {
    youtube.stop.stop_by(deadline);
    let reports: [ShutdownReport; 3] = tokio::join!(
        stop_component("bot", bot),
        stop_component("admin", admin),
        stop_youtube(youtube.join, deadline),
    )
    .into();
    let mut report = ShutdownReport::joined();
    for stopped in reports {
        report.merge(stopped);
    }
    report
}

async fn stop_component(
    name: &'static str,
    step: impl Future<Output = ShutdownReport>,
) -> ShutdownReport {
    let mut report = match panicguard::guard(name, step).await {
        Ok(report) => report,
        Err(panic_error) => ShutdownReport {
            joined: false,
            errors: vec![Failure::wrap("panicked", panic_error)],
        },
    };
    report.errors = report
        .errors
        .into_iter()
        .map(|error| Failure::wrap(format!("shutdown {name}"), error))
        .collect();
    log_stopped(name, &report);
    report
}

async fn stop_youtube(mut join: JoinHandle<Option<Failure>>, deadline: Instant) -> ShutdownReport {
    let errors = match tokio::time::timeout_at(deadline, &mut join).await {
        Ok(Ok(failure)) => failure.into_iter().collect(),
        Ok(Err(error)) => vec![Failure::new(format!("join error: {error}"))],
        Err(_) => {
            join.abort();
            let _ = join.await;
            vec![Failure::new("deadline exceeded; task aborted")]
        }
    };
    let report = ShutdownReport {
        joined: true,
        errors: errors
            .into_iter()
            .map(|error| Failure::wrap("shutdown youtube", error))
            .collect(),
    };
    log_stopped("youtube", &report);
    report
}

fn log_stopped(name: &'static str, report: &ShutdownReport) {
    for error in &report.errors {
        tracing::error!(component = name, error = %error, "runtime component shutdown failed");
    }
    if report.errors.is_empty() {
        tracing::info!(component = name, "runtime component stopped");
    }
}
