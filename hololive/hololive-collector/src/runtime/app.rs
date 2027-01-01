use std::future::Future;
use std::pin::Pin;
use std::sync::{Arc, Mutex, PoisonError};
use std::time::Duration;

use envutil::Env;
use hololive_collector_core::collection::RetryBounds;
use hololive_collector_lease::publish::{Publisher, PublisherConfig};
use hololive_collector_providers::eventgrade;
use hololive_collector_providers::holodexcollector::HolodexRunner;
use hololive_collector_providers::officialcollector::OfficialRunner;
use hololive_collector_providers::xtimeline;
use hololive_collector_youtubejs::youtubejscollector::{
    ChannelLiveCheckRunner, ChannelLiveRunner, ChannelMetadataRunner, CommunityRunner,
    ContentRunner, VideoLiveCheckRunner,
};
use hololive_http::exposition::{Gather, Sources};
use hololive_http::httpserver::{Bound, Metrics, Responder, Router, Running, RuntimeRoutes};
use hololive_shared::failure::{Context, Failure};
use hololive_shared::health::Health;
use hololive_shared::lifecycle::{self, Options, Reporter};
use hololive_shared::metrics::Families;
use time::OffsetDateTime;
use tokio::time::{Instant, timeout_at};
use tokio_util::sync::CancellationToken;
use tokio_util::task::TaskTracker;
use workercontract::ProfileFileChecker;

use super::infra::{DatabaseWait, Infrastructure};
use super::readiness::{
    Body, DISABLED_CONTENT_TYPE, PROBE_CONTENT_TYPE, PostgresQueue, Probe, RUNTIME_NAME,
};
use super::{
    Collector, ExecutionProfile, Executor, Inflight, Observers, Parts, Registry, Scheduler,
    SchedulerConfig, Settings, Workers, profile_input, workers,
};
use crate::config::{RuntimeConfig, WORKER_COLLECTION};

pub const SHUTDOWN_TIMEOUT: Duration = Duration::from_secs(10);
const INFRA_CLOSE_RESERVE: Duration = Duration::from_secs(4);
const RUNTIME_ALLOWED_ENV: &str = "COLLECTOR_RUNTIME_ALLOWED";

struct Collection {
    infra: Infrastructure,
    scheduler: Arc<Scheduler>,
    instance_id: String,
}

pub struct Runtime {
    bound: Bound,
    checker: Arc<ProfileFileChecker>,
    collection: Option<Arc<Collection>>,
}

pub fn collection_enabled(config: &RuntimeConfig) -> bool {
    config
        .profile
        .profile()
        .workers
        .get(WORKER_COLLECTION)
        .is_some_and(|worker| worker.executor.enabled)
}

pub async fn build(
    config: &RuntimeConfig,
    env: &Env,
    health: Arc<Health>,
    wait: &DatabaseWait,
) -> Result<Runtime, Failure> {
    if !config.ownership.runtime_allowed {
        return Err(Failure::new(format!(
            "collector runtime disabled: set {RUNTIME_ALLOWED_ENV}=true on the owning host"
        )));
    }
    if !collection_enabled(config) {
        return disabled(config, health).context("assemble disabled runtime");
    }
    let infra = Infrastructure::open(config, env, wait)
        .await
        .context("init infrastructure")?;
    let assembled = assemble(config, &infra).and_then(|(scheduler, served)| {
        let runtime = serve(config, health, served)?;
        if Instant::now() >= wait.deadline {
            return Err(Failure::new("collector startup deadline exceeded"));
        }
        Ok((scheduler, runtime))
    });
    let (scheduler, mut runtime) = match assembled {
        Ok(ready) => ready,
        Err(error) => return Err(infra.abandon(error, wait.deadline).await),
    };
    runtime.collection = Some(Arc::new(Collection {
        infra,
        scheduler,
        instance_id: config.collector.instance_id.clone(),
    }));
    Ok(runtime)
}

fn disabled(config: &RuntimeConfig, health: Arc<Health>) -> Result<Runtime, Failure> {
    let built = workers::<hololive_collector_lease::Repository>(&config.profile, None)
        .context("collector worker registry")?;
    let body = Body::disabled(
        &config.collector.instance_id,
        config.collector.policy.queue_capacity,
    );
    let ready: Responder = Arc::new(move || {
        let reply = body.reply(DISABLED_CONTENT_TYPE);
        Box::pin(async move { reply })
    });
    let served = Served {
        ready,
        sources: Sources::default(),
        workers: built,
    };
    serve(config, health, served)
}

struct Served {
    ready: Responder,
    sources: Sources,
    workers: Workers,
}

type Assembled = (Arc<Scheduler>, Served);

fn assemble(config: &RuntimeConfig, infra: &Infrastructure) -> Result<Assembled, Failure> {
    let repository = executor_repository(config, infra)?;
    let executor = Arc::new(executor(config, infra, repository.clone())?);
    let policy = &config.collector.policy;
    let scheduler = Arc::new(Scheduler::new(
        Arc::clone(&executor),
        repository,
        SchedulerConfig {
            workers: policy.total_workers,
            queue_capacity: policy.queue_capacity,
            acquisition_batch: policy.acquisition_batch,
            poll_cadence: policy.acquisition_cadence,
            db_timeout: policy.db_timeout,
        },
    ));
    let built = workers(&config.profile, Some(&scheduler)).context("collector worker registry")?;
    let observers = executor.observers().clone();
    let probe = Arc::new(Probe {
        instance_id: config.collector.instance_id.clone(),
        helper_timeout: config.collector.limits.helper_health_timeout,
        db_timeout: policy.db_timeout,
        scheduler: Arc::clone(&scheduler),
        helper: Arc::clone(&infra.helper),
        store: PostgresQueue::new(infra.pool.clone()),
        tracker: Arc::clone(&observers.readiness),
    });
    let timeout = config.collector.limits.readiness_timeout;
    let ready: Responder = Arc::new(move || {
        let probe = Arc::clone(&probe);
        Box::pin(async move {
            probe
                .evaluate(Instant::now() + timeout)
                .await
                .reply(PROBE_CONTENT_TYPE)
        })
    });
    let sources = Sources {
        pools: vec![(RUNTIME_NAME.to_owned(), infra.pool.clone())],
        workers: None,
        extra: vec![collector_families(&observers, infra)],
    };
    Ok((
        scheduler,
        Served {
            ready,
            sources,
            workers: built,
        },
    ))
}

fn collector_families(observers: &Observers, infra: &Infrastructure) -> Gather {
    let metrics = Arc::clone(&observers.metrics);
    let rpc = Arc::clone(&infra.rpc_metrics);
    let helper = Arc::clone(&infra.helper);
    Arc::new(move |mut families: Families| {
        let (metrics, rpc, helper) = (Arc::clone(&metrics), Arc::clone(&rpc), Arc::clone(&helper));
        Box::pin(async move {
            metrics.export(&mut families, OffsetDateTime::now_utc());
            rpc.export(&mut families);
            helper.export_proof(&mut families).await;
            families
        })
    })
}

fn executor_repository(
    config: &RuntimeConfig,
    infra: &Infrastructure,
) -> Result<hololive_collector_lease::Repository, Failure> {
    let policy = &config.collector.policy;
    hololive_collector_lease::Repository::new(
        infra.pool.clone(),
        hololive_collector_lease::Config {
            lease_ttl: policy.lease_ttl,
            renew_interval: policy.renew_interval,
            renew_timeout: policy.renew_timeout,
            db_timeout: policy.db_timeout,
            cleanup_timeout: policy.cleanup_timeout,
            min_release_jitter: policy.release_jitter_min,
            max_release_jitter: policy.release_jitter_max,
            acquisition_batch: policy.acquisition_batch,
            queue_capacity: policy.queue_capacity,
        },
    )
    .context("build collector: collection lease repository")
}

fn executor(
    config: &RuntimeConfig,
    infra: &Infrastructure,
    repository: hololive_collector_lease::Repository,
) -> Result<Executor, Failure> {
    let collector = &config.collector;
    let (policy, limits) = (&collector.policy, &collector.limits);
    let publisher = Publisher::new(
        infra.pool.clone(),
        PublisherConfig {
            db_timeout: policy.db_timeout,
            publish_timeout: policy.publish_timeout,
        },
    );
    let registry = Registry::new(
        runners(infra, &publisher, policy.collection_overhead),
        |job| {
            ExecutionProfile::new(profile_input(
                job,
                collector,
                config.holodex.timeout,
                config.official_schedule.timeout,
            ))
        },
    )
    .context("build collector: job registry")?;
    let parts = Parts {
        repository,
        registry,
        publisher,
        owner: format!(
            "{}:{}",
            collector.instance_id.trim(),
            uuid::Uuid::new_v4().simple()
        ),
        settings: Settings {
            db_timeout: policy.db_timeout,
            admission_timeout: policy.provider_admission_timeout,
            publish_timeout: policy.publish_timeout,
            cleanup_timeout: policy.cleanup_timeout,
            queue_max_age: policy.queue_max_age,
            max_pages: limits.max_pages,
            max_target_roster_rows: limits.max_target_roster_rows,
            retry: RetryBounds::new(policy.retry_min, policy.retry_max)
                .context("build collector: retry bounds")?,
        },
        inflight: Inflight {
            holodex: policy.holodex_max_inflight,
            official: policy.official_max_inflight,
            youtubejs: policy.youtubejs_max_inflight,
        },
    };
    Ok(Executor::new(parts, Observers::default()))
}

fn runners(
    infra: &Infrastructure,
    publisher: &Publisher,
    overhead: Duration,
) -> Vec<Arc<dyn Collector>> {
    let rpc = &infra.rpc;
    vec![
        Arc::new(CommunityRunner::new(Arc::clone(rpc))),
        Arc::new(ContentRunner::new(
            Arc::clone(rpc),
            publisher.clone(),
            overhead,
        )),
        Arc::new(ChannelLiveRunner::new(Arc::clone(rpc))),
        Arc::new(ChannelLiveCheckRunner::new(Arc::clone(rpc))),
        Arc::new(ChannelMetadataRunner::new(Arc::clone(rpc))),
        Arc::new(VideoLiveCheckRunner::new(Arc::clone(rpc))),
        Arc::new(HolodexRunner::live(Arc::clone(&infra.holodex))),
        Arc::new(HolodexRunner::metadata(Arc::clone(&infra.holodex))),
        Arc::new(HolodexRunner::schedule(infra.holodex.schedule_feed())),
        Arc::new(OfficialRunner::new(Arc::clone(&infra.official))),
    ]
}

fn serve(config: &RuntimeConfig, health: Arc<Health>, served: Served) -> Result<Runtime, Failure> {
    let registry = Arc::new(served.workers.registry);
    let metrics: Metrics = Sources {
        workers: Some(registry),
        ..served.sources
    }
    .metrics();
    let router = Router::runtime(
        health,
        metrics.clone(),
        RuntimeRoutes {
            api_key: config.server.api_key.clone(),
            gzip: true,
            ready: Some(served.ready),
            ..RuntimeRoutes::default()
        },
    );
    let bound = Bound::bind(&config.server, router, metrics).context("runtime HTTP servers")?;
    Ok(Runtime {
        bound,
        checker: served.workers.checker,
        collection: None,
    })
}

type Slot = Arc<Mutex<Option<Running>>>;
type Stopping = Pin<Box<dyn Future<Output = Result<(), Failure>> + Send>>;
type Start = Box<dyn FnOnce(CancellationToken, Reporter) + Send>;
type Stop = Box<dyn FnOnce(Instant) -> Stopping + Send>;
type RuntimeOptions = Options<Start, fn(&'static str), Stop>;

impl Runtime {
    pub(crate) async fn abandon(self, cause: Failure, deadline: Instant) -> Failure {
        drop(self.bound);
        match self.collection {
            Some(collection) => collection.infra.abandon(cause, deadline).await,
            None => cause,
        }
    }

    pub fn metrics_addr(&self) -> Option<std::net::SocketAddr> {
        self.bound.metrics_addr()
    }

    pub async fn run(self) -> Result<(), Failure> {
        lifecycle::run(self.options()).await
    }

    fn options(self) -> RuntimeOptions {
        let Self {
            bound,
            checker,
            collection,
        } = self;
        let tasks = TaskTracker::new();
        let running: Slot = Arc::default();
        let (start_tasks, start_running, start_collection) =
            (tasks.clone(), Arc::clone(&running), collection.clone());
        Options {
            shutdown_timeout: SHUTDOWN_TIMEOUT,
            start: Box::new(move |token: CancellationToken, reporter: Reporter| {
                let started = Started {
                    tasks: start_tasks,
                    token,
                    reporter,
                };
                started.checker(checker);
                if let Some(collection) = start_collection {
                    started.collection(&collection);
                }
                let addr = bound.h3_addr();
                *start_running.lock().unwrap_or_else(PoisonError::into_inner) = Some(bound.start());
                tracing::info!(runtime = RUNTIME_NAME, addr = %addr, "collector HTTP server started");
                tracing::info!(
                    event = "collector_started",
                    runtime = RUNTIME_NAME,
                    "collector started"
                );
            }),
            on_signal: received,
            shutdown: Box::new(move |deadline: Instant| -> Stopping {
                Box::pin(shutdown(deadline, collection, running, tasks))
            }),
        }
    }
}

fn received(signal: &'static str) {
    tracing::info!(runtime = RUNTIME_NAME, signal, "Received shutdown signal");
}

struct Started {
    tasks: TaskTracker,
    token: CancellationToken,
    reporter: Reporter,
}

impl Started {
    fn checker(&self, checker: Arc<ProfileFileChecker>) {
        let token = self.token.clone();
        self.tasks.spawn(async move {
            tokio::select! {
                biased;
                () = token.cancelled() => {}
                () = checker.run() => {}
            }
        });
    }

    fn collection(&self, collection: &Arc<Collection>) {
        self.watch_helper(collection);
        match collection.scheduler.start(&self.token) {
            Ok(()) => tracing::info!(runtime = RUNTIME_NAME, "Scraper scheduler started"),
            Err(error) => self
                .reporter
                .report(Failure::wrap("start lease scheduler", error)),
        }
        self.event_grade(collection);
        self.x_timeline(collection);
        self.watch_fatal(collection);
    }

    fn watch_helper(&self, collection: &Arc<Collection>) {
        let (collection, token, reporter) = (
            Arc::clone(collection),
            self.token.clone(),
            self.reporter.clone(),
        );
        self.tasks.spawn(async move {
            let helper = &collection.infra.helper;
            tokio::select! {
                biased;
                () = token.cancelled() => {}
                () = helper.done() => {
                    if !token.is_cancelled() {
                        reporter.report(helper_exit(helper.exit_status()));
                    }
                }
            }
        });
    }

    fn event_grade(&self, collection: &Arc<Collection>) {
        let Some(client) = collection.infra.event_grade.clone() else {
            return;
        };
        let (collection, token, reporter) = (
            Arc::clone(collection),
            self.token.clone(),
            self.reporter.clone(),
        );
        self.tasks.spawn(async move {
            let runner = eventgrade::Runner::new(
                collection.infra.pool.clone(),
                &*client,
                &collection.instance_id,
            );
            if let Err(error) = runner.run(&token).await {
                reporter.report(Failure::wrap("event grade runner", error));
            }
        });
    }

    fn x_timeline(&self, collection: &Arc<Collection>) {
        let Some(account) = collection.infra.x_timeline.clone() else {
            return;
        };
        let (pool, token) = (collection.infra.pool.clone(), self.token.clone());
        self.tasks.spawn(async move {
            xtimeline::Runner::new(pool, account).run(&token).await;
        });
    }

    fn watch_fatal(&self, collection: &Arc<Collection>) {
        let (collection, token, reporter) = (
            Arc::clone(collection),
            self.token.clone(),
            self.reporter.clone(),
        );
        self.tasks.spawn(async move {
            let fatal = &collection.scheduler.executor().observers().fatal;
            tokio::select! {
                biased;
                () = token.cancelled() => {}
                () = fatal.raised().cancelled() => {
                    if let Some(first) = fatal.first() {
                        reporter.report(Failure::new(first.to_string()));
                    }
                }
            }
        });
    }
}

fn helper_exit(status: Option<std::process::ExitStatus>) -> Failure {
    status.map_or_else(
        || Failure::new("youtube.js helper exited"),
        |status| Failure::new(format!("youtube.js helper exited: {status}")),
    )
}

async fn shutdown(
    deadline: Instant,
    collection: Option<Arc<Collection>>,
    running: Slot,
    tasks: TaskTracker,
) -> Result<(), Failure> {
    let drained_by = deadline
        .checked_sub(INFRA_CLOSE_RESERVE)
        .unwrap_or(deadline);
    let scheduler = async {
        match &collection {
            Some(collection) => stop_scheduler(collection, drained_by).await,
            None => None,
        }
    };
    let (scheduler, servers, background) = tokio::join!(
        scheduler,
        stop_servers(&running, drained_by),
        stop_tasks(&tasks, drained_by)
    );
    let infra = match &collection {
        Some(_) if scheduler.is_some() || servers.is_some() || background.is_some() => {
            tracing::warn!(
                runtime = RUNTIME_NAME,
                "Skipping collector infrastructure close while borrowers are still running"
            );
            None
        }
        Some(collection) => collection
            .infra
            .close(deadline)
            .await
            .context("close collector infrastructure")
            .err(),
        None => None,
    };
    if let Some(failure) = Failure::join(
        [scheduler, servers, background, infra]
            .into_iter()
            .flatten(),
    ) {
        return Err(failure);
    }
    tracing::info!(
        event = "collector_stopped",
        runtime = RUNTIME_NAME,
        "collector stopped"
    );
    Ok(())
}

async fn stop_scheduler(collection: &Collection, deadline: Instant) -> Option<Failure> {
    collection
        .scheduler
        .stop(deadline.saturating_duration_since(Instant::now()))
        .await
        .context("stop lease scheduler")
        .err()
}

async fn stop_servers(running: &Slot, deadline: Instant) -> Option<Failure> {
    let servers = running
        .lock()
        .unwrap_or_else(PoisonError::into_inner)
        .take()?;
    let error = servers.shutdown(deadline).await.err()?;
    tracing::error!(error = %error, "collector HTTP shutdown failed");
    Some(error)
}

async fn stop_tasks(tasks: &TaskTracker, deadline: Instant) -> Option<Failure> {
    tasks.close();
    timeout_at(deadline, tasks.wait())
        .await
        .err()
        .map(|_| Failure::new("collector background tasks did not stop before the deadline"))
}

#[cfg(test)]
mod tests;
