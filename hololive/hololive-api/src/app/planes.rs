use std::future::Future;
use std::pin::Pin;
use std::sync::Arc;

use envutil::Env;
use hololive_shared::exposition::{Families, Gather, Sources};
use hololive_shared::failure::Failure;
use hololive_shared::health::Health;
use hololive_shared::holodex;
use hololive_shared::httpserver;
use hololive_shared::lifecycle::Reporter;
use hololive_shared::panicguard;
use hololive_shared::valkey::{self, Signaler};
use tokio::task::JoinHandle;
use tokio::time::Instant;
use tokio_util::sync::CancellationToken;

use crate::admin::runtime::{
    self as admin_runtime, AdminRuntime, CardDataChange, OnCardDataChanged, RunningAdminRuntime,
};
use crate::bot::orchestration::ProdBot;
use crate::bot::runtime::{self as bot_runtime, BotPlane, BotRuntime, RunningBotRuntime};
use crate::config::RuntimeConfig;
use crate::youtube::runtime as youtube_runtime;

use super::infra::Infrastructure;
use super::workers::build_registry;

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
            bot_runtime::Dependencies {
                pool: infra.bot_pool.clone(),
                valkey: Arc::clone(&infra.valkey),
                acl: Arc::clone(&infra.acl),
                holodex: Arc::clone(&infra.holodex),
                health: Arc::clone(health),
            },
        ))
        .await
        {
            Ok(plane) => plane,
            Err(error) => {
                let _ = infra.close(Instant::now() + super::SHUTDOWN_TIMEOUT).await;
                return Err(Failure::wrap("build bot plane", error));
            }
        };
        let ctx = BuildCtx {
            config,
            env,
            health,
        };
        Box::pin(assemble_remaining(ctx, infra, bot_plane)).await
    }

    pub fn start(self, shutdown: &CancellationToken, reporter: &Reporter) -> RunningPlanes {
        let youtube = spawn_youtube(self.youtube, shutdown.child_token(), reporter.clone());
        tracing::info!(component = "youtube", "runtime component started");
        let admin = self.admin.start();
        tracing::info!(component = "admin", "runtime component started");
        let bot = self.bot.start();
        tracing::info!(component = "bot", "runtime component started");
        RunningPlanes {
            infra: self.infra,
            bot,
            admin,
            youtube,
        }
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
        Ok(runtime) => runtime,
        Err(error) => {
            bot_plane.close().await;
            let _ = infra.close(Instant::now() + super::SHUTDOWN_TIMEOUT).await;
            return Err(Failure::wrap("build admin plane", error));
        }
    };
    let youtube = match build_youtube(ctx.config, ctx.health, &infra).await {
        Ok(runtime) => runtime,
        Err(error) => {
            abort_admin_and_bot(admin, bot_plane, infra).await;
            return Err(Failure::wrap("build youtube plane", error));
        }
    };
    Box::pin(finalize_planes(BuiltPlanes {
        config: ctx.config,
        infra,
        bot_plane,
        admin,
        youtube,
    }))
    .await
}

struct BuiltPlanes<'a> {
    config: &'a RuntimeConfig,
    infra: Infrastructure,
    bot_plane: BotPlane,
    admin: AdminRuntime,
    youtube: youtube_runtime::Runtime,
}

async fn finalize_planes(built: BuiltPlanes<'_>) -> Result<AssembledPlanes, Failure> {
    let youtube_handle = built.youtube.handle();
    let workers = match build_registry(
        &built.config.bot.api_worker_profile.loaded,
        built.bot_plane.worker_registrations(),
        youtube_handle.registration(),
    ) {
        Ok(workers) => workers,
        Err(error) => {
            abort_admin_and_bot(built.admin, built.bot_plane, built.infra).await;
            return Err(Failure::wrap("build worker registry", error));
        }
    };
    let metrics = build_metrics(
        &built.infra,
        &built.bot_plane,
        &youtube_handle,
        &workers.registry,
    );
    let bot = match built.bot_plane.bind_http(metrics, Some(workers.checker)) {
        Ok(runtime) => runtime,
        Err(error) => {
            let _ = built
                .admin
                .start()
                .shutdown(Instant::now() + super::SHUTDOWN_TIMEOUT)
                .await;
            let _ = built
                .infra
                .close(Instant::now() + super::SHUTDOWN_TIMEOUT)
                .await;
            return Err(Failure::wrap("bind bot HTTP servers", error));
        }
    };
    Ok(AssembledPlanes {
        infra: built.infra,
        bot,
        admin: built.admin,
        youtube: built.youtube,
    })
}

async fn abort_admin_and_bot(admin: AdminRuntime, bot_plane: BotPlane, infra: Infrastructure) {
    let _ = admin
        .start()
        .shutdown(Instant::now() + super::SHUTDOWN_TIMEOUT)
        .await;
    bot_plane.close().await;
    let _ = infra.close(Instant::now() + super::SHUTDOWN_TIMEOUT).await;
}

async fn build_admin(
    ctx: BuildCtx<'_>,
    infra: &Infrastructure,
    bot_plane: &BotPlane,
) -> Result<AdminRuntime, Failure> {
    let on_changed = card_data_callback(bot_plane.bot());
    let deps = admin_runtime::Dependencies {
        pool: infra.admin_pool.clone(),
        valkey: (*infra.valkey).clone(),
        acl: Arc::clone(&infra.acl),
        holodex: Arc::clone(&infra.holodex),
        iris_rooms: Some((*bot_plane.iris_client()).clone()),
        health: Arc::clone(ctx.health),
        on_card_data_changed: Some(on_changed),
    };
    Box::pin(admin_runtime::build_admin_runtime(
        &ctx.config.admin,
        ctx.env,
        deps,
    ))
    .await
}

async fn build_youtube(
    config: &RuntimeConfig,
    health: &Arc<Health>,
    infra: &Infrastructure,
) -> Result<youtube_runtime::Runtime, Failure> {
    let wakeup = Signaler::new(&infra.valkey, valkey::YOUTUBE_DELIVERY);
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
    bot_plane: &BotPlane,
    youtube: &youtube_runtime::Handle,
    registry: &Arc<workercontract::Registry>,
) -> httpserver::Metrics {
    let bot_gather = bot_plane.metrics_gatherer();
    let yt_gather = youtube_and_holodex_gatherer(youtube.clone());
    Sources {
        pools: vec![
            ("bot".to_owned(), infra.bot_pool.clone()),
            ("admin".to_owned(), infra.admin_pool.clone()),
            ("youtube_plane".to_owned(), infra.youtube_pool.clone()),
        ],
        workers: Some(Arc::clone(registry)),
        extra: vec![bot_gather, yt_gather],
    }
    .metrics()
}

fn youtube_and_holodex_gatherer(handle: youtube_runtime::Handle) -> Gather {
    Arc::new(move |mut families: Families| {
        let handle = handle.clone();
        Box::pin(async move {
            handle.export(&mut families);
            holodex::export(&mut families);
            families
        })
    })
}

pub fn card_data_callback(bot: Arc<ProdBot>) -> OnCardDataChanged {
    Arc::new(move |change| dispatch_card_data_change(bot.as_ref(), &change))
}

pub fn dispatch_card_data_change(bot: &ProdBot, change: &CardDataChange) {
    if change.all {
        bot.trigger_card_prerender();
    } else if change.profile_member_id > 0 || !change.profile_channel_ids.is_empty() {
        bot.mark_member_profile_dirty(change.profile_member_id, &change.profile_channel_ids);
    } else if !change.schedule_channel_id.is_empty() {
        bot.mark_schedule_channel_dirty(&change.schedule_channel_id);
    } else if change.schedule_member_id > 0 {
        bot.mark_schedule_member_dirty(change.schedule_member_id);
    } else {
        bot.trigger_card_prerender();
    }
}

struct RunningYouTube {
    cancel: CancellationToken,
    join: JoinHandle<()>,
}

fn spawn_youtube(
    runtime: youtube_runtime::Runtime,
    cancel: CancellationToken,
    reporter: Reporter,
) -> RunningYouTube {
    let task_cancel = cancel.clone();
    let join = tokio::spawn(async move {
        let result = Box::pin(panicguard::guard(
            "youtube-plane",
            runtime.run(task_cancel.clone()),
        ))
        .await;
        match result {
            Ok(Err(error)) if !task_cancel.is_cancelled() => {
                reporter.report(Failure::wrap("youtube plane runtime", error));
            }
            Ok(Ok(()) | Err(_)) => {}
            Err(panic_error) => {
                reporter.report(Failure::wrap("youtube plane panicked", panic_error));
            }
        }
    });
    RunningYouTube { cancel, join }
}

pub struct RunningPlanes {
    infra: Infrastructure,
    bot: RunningBotRuntime,
    admin: RunningAdminRuntime,
    youtube: RunningYouTube,
}

impl RunningPlanes {
    pub async fn shutdown(self, deadline: Instant) -> Result<(), Failure> {
        let mut errors = Vec::new();
        let bot_ok = record_stop(
            &mut errors,
            stop_component("bot", self.bot.shutdown(deadline)).await,
        );
        let admin_ok = record_stop(
            &mut errors,
            stop_component("admin", self.admin.shutdown(deadline)).await,
        );
        self.youtube.cancel.cancel();
        let yt_ok = record_stop(&mut errors, stop_youtube(self.youtube.join, deadline).await);
        if !(bot_ok && admin_ok && yt_ok) {
            errors.push(Failure::new(
                "shared infrastructure retained: plane resource users have not joined",
            ));
            return Failure::join(errors).map_or(Ok(()), Err);
        }
        if let Err(error) = self.infra.close(deadline).await {
            errors.push(error);
        }
        Failure::join(errors).map_or(Ok(()), Err)
    }
}

fn record_stop(errors: &mut Vec<Failure>, result: Result<(), Failure>) -> bool {
    match result {
        Ok(()) => true,
        Err(error) => {
            errors.push(error);
            false
        }
    }
}

async fn stop_component(
    name: &'static str,
    step: impl Future<Output = Result<(), Failure>>,
) -> Result<(), Failure> {
    let res = panicguard::guard(name, step).await;
    match res {
        Ok(Ok(())) => {
            tracing::info!(component = name, "runtime component stopped");
            Ok(())
        }
        Ok(Err(error)) => {
            let wrapped = Failure::wrap(format!("shutdown {name}"), error);
            tracing::error!(component = name, error = %wrapped, "runtime component shutdown failed");
            Err(wrapped)
        }
        Err(panic_error) => {
            let wrapped = Failure::wrap(format!("shutdown {name}"), panic_error);
            tracing::error!(component = name, error = %wrapped, "runtime component shutdown panicked");
            Err(wrapped)
        }
    }
}

async fn stop_youtube(join: JoinHandle<()>, deadline: Instant) -> Result<(), Failure> {
    let joined = tokio::time::timeout_at(deadline, join).await;
    match joined {
        Ok(Ok(())) => {
            tracing::info!(component = "youtube", "runtime component stopped");
            Ok(())
        }
        Ok(Err(error)) => {
            let failure = Failure::new(format!("shutdown youtube join error: {error}"));
            tracing::error!(component = "youtube", error = %failure, "runtime component shutdown failed");
            Err(failure)
        }
        Err(_) => {
            let failure = Failure::new("shutdown youtube: deadline exceeded");
            tracing::error!(component = "youtube", error = %failure, "runtime component shutdown failed");
            Err(failure)
        }
    }
}

pub type ShutdownStep = Pin<Box<dyn Future<Output = Result<(), Failure>> + Send>>;

#[cfg(test)]
pub async fn shutdown_sequence_for_test(
    steps: Vec<(&'static str, ShutdownStep)>,
) -> Vec<&'static str> {
    let mut stopped = Vec::new();
    for (name, step) in steps.into_iter().rev() {
        let _ = step.await;
        stopped.push(name);
    }
    stopped
}
