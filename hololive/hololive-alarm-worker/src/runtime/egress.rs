use std::sync::Arc;

use hololive_alarm_checker::{Checker, LiveSource};
use hololive_alarm_core::config::{RuntimeConfig, WORKER_ALARM_DISPATCH, WORKER_YOUTUBE_DELIVERY};
use hololive_alarm_core::ledger::{self, Publisher, Reconciled};
use hololive_alarm_dispatch::maintenance::{BacklogObserver, Maintenance};
use hololive_alarm_dispatch::render::Renderer;
use hololive_alarm_dispatch::runner::{self, Runner};
use hololive_alarm_sources::{celebration, eventgrade, xspaces};
use hololive_alarm_youtube::handoff::Reconciler;
use hololive_alarm_youtube::kv::ValkeyKv;
use hololive_alarm_youtube::youtube::engine::Engine;
use hololive_db::postgres::Pool;
use hololive_shared::alarmtiming::Targets;
use hololive_shared::failure::{Context, Failure};
use hololive_shared::kakaobot;
use hololive_store::iris::Sender;
use hololive_store::kakaoroom::Catalog;
use iris_client::Client;
use tokio::sync::{Notify, watch};

use super::infra::instance_id;
use super::runners::Assembly;
use super::workers::{Instruments, configured_workers};

const RUNTIME_ROLE_WORKER: &str = "worker";

pub fn scheduler_enabled(configured_role: &str) -> bool {
    let role = configured_role.trim().to_lowercase();
    role.is_empty() || role == RUNTIME_ROLE_WORKER
}

pub struct Deps<'a> {
    pub config: &'a RuntimeConfig,
    pub pool: Pool,
    pub kv: Arc<ValkeyKv>,
    pub iris: Client,
    pub kakao: Option<kakaobot::Sender>,
    pub rooms: Option<Arc<Catalog<Client>>>,
    pub publisher: Publisher,
    pub wake: Arc<Notify>,
}

impl Deps<'_> {
    pub fn sender(&self) -> Sender<Client> {
        Sender::new(self.iris.clone(), self.rooms.clone()).with_kakao(self.kakao.clone())
    }

    pub fn store(&self) -> ledger::Store {
        ledger::Store::new(self.pool.clone())
    }
}

pub fn scheduler<S: LiveSource>(
    deps: &Deps<'_>,
    assembly: &mut Assembly,
    holodex: S,
    targets: watch::Receiver<Targets>,
) {
    let role = &deps.config.ownership.notification_scheduler_role;
    if !scheduler_enabled(role) {
        tracing::info!(
            runtime_role = RUNTIME_ROLE_WORKER,
            configured_role = role.trim(),
            "Alarm runtime scheduler disabled for this runtime"
        );
        return;
    }
    let checker = Arc::new(Checker::new(
        deps.config,
        hololive_alarm_checker::Parts {
            pool: deps.pool.clone(),
            holodex,
            kv: Arc::clone(&deps.kv),
            publisher: deps.publisher.clone(),
            targets,
        },
    ));
    let run = Arc::clone(&checker);
    assembly.run("alarm-worker-scheduler", move |token| async move {
        tracing::info!("Alarm runtime scheduler started");
        hololive_alarm_checker::run(&run, token).await;
    });
    assembly.export(move |families| checker.export(families));
}

pub fn alarm_dispatch(
    deps: &Deps<'_>,
    assembly: &mut Assembly,
    templates: hololive_store::template::Renderer,
    instruments: &Instruments,
) -> Result<(), Failure> {
    let policy = deps.config.profile.alarm_dispatch;
    if !policy.enabled {
        tracing::info!("Alarm dispatch consumer disabled");
        return Ok(());
    }
    let instrumentation = &instruments.alarm_dispatch;
    let runner = Arc::new(Runner::new(runner::Parts {
        worker: deps
            .store()
            .worker(instance_id("dispatcher").context("new alarm dispatch consumer")?),
        sender: deps.sender(),
        renderer: Renderer::new(
            deps.pool.clone(),
            templates,
            deps.config.short_link_origin.clone(),
        ),
        kv: Arc::clone(&deps.kv),
        policy,
        wakeup: Arc::clone(&deps.wake),
        tracker: Arc::clone(&instrumentation.tracker),
        counters: Arc::clone(&instrumentation.counters),
    }));
    let reconciler = Arc::new(Reconciler::new(
        Arc::new(Reconciled::new(deps.store(), Arc::clone(&deps.kv))),
        Arc::new(deps.iris.clone()),
        policy.handoff_horizon,
        policy.poll_interval,
    ));
    let workers = configured_workers(&deps.config.profile, WORKER_ALARM_DISPATCH);
    let (tracker, run) = (Arc::clone(&instrumentation.tracker), Arc::clone(&runner));
    assembly.run("alarm-dispatch", move |token| async move {
        let _workers = tracker.start_workers(workers);
        Box::pin(run.run(&token)).await;
    });
    let run = Arc::clone(&reconciler);
    assembly.run(
        "alarm-dispatch-handoff-reconciler",
        move |token| async move {
            run.run(&token).await;
        },
    );
    assembly.export(move |families| {
        runner.export(families);
        reconciler.export(families);
    });
    Ok(())
}

pub fn maintenance(deps: &Deps<'_>, assembly: &mut Assembly) {
    let retention = Arc::new(Maintenance::new(deps.store(), deps.config.retention));
    let backlog = Arc::new(BacklogObserver::new(deps.store()));
    let run = Arc::clone(&retention);
    assembly.run("alarm-dispatch-maintenance", move |token| async move {
        run.run(&token).await;
    });
    let run = Arc::clone(&backlog);
    assembly.run("alarm-dispatch-backlog-observer", move |token| async move {
        run.run(&token).await;
    });
    assembly.export(move |families| {
        retention.export(families);
        backlog.export(families);
    });
}

pub fn youtube(
    deps: &Deps<'_>,
    assembly: &mut Assembly,
    engine: &Engine<ValkeyKv, Client>,
    instruments: &Instruments,
) {
    if !deps.config.profile.youtube_delivery.enabled {
        tracing::info!("YouTube outbox dispatcher disabled");
        return;
    }
    let reconciler = Arc::new(engine.reconciler(Arc::new(deps.iris.clone())));
    let workers = configured_workers(&deps.config.profile, WORKER_YOUTUBE_DELIVERY);
    let (tracker, run) = (
        Arc::clone(&instruments.youtube_delivery.tracker),
        engine.clone(),
    );
    assembly.run("youtube-outbox", move |token| async move {
        tracing::info!("YouTube outbox dispatcher started by alarm-worker");
        let _workers = tracker.start_workers(workers);
        run.run(&token).await;
    });
    let run = Arc::clone(&reconciler);
    assembly.run(
        "youtube-delivery-handoff-reconciler",
        move |token| async move {
            run.run(&token).await;
        },
    );
    assembly.export(move |families| reconciler.export(families));
}

pub fn background(deps: &Deps<'_>, assembly: &mut Assembly) -> Result<(), Failure> {
    if let Some(settings) = deps.config.celebration {
        let schedule = celebration::Schedule::new(settings.check_hour_kst)
            .ok_or_else(|| Failure::new("celebration runner: check hour must be 0-23"))?;
        let (pool, publisher) = (deps.pool.clone(), deps.publisher.clone());
        assembly.run("alarm-worker-celebration", move |token| {
            celebration::run(pool, publisher, schedule, token)
        });
    } else {
        tracing::info!("Celebration runner disabled");
    }
    if let Some(settings) = &deps.config.x_spaces {
        let runner = xspaces::Runner::load(settings, deps.pool.clone(), deps.publisher.clone())
            .context("X spaces")?;
        assembly.run("alarm-worker-x-spaces", move |token| runner.run(token));
    }
    let (pool, publisher) = (deps.pool.clone(), deps.publisher.clone());
    assembly.run("alarm-worker-event-grade", move |token| {
        eventgrade::run(pool, publisher, token)
    });
    Ok(())
}
