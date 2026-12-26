use std::future::Future;
use std::net::SocketAddr;
use std::pin::Pin;
use std::sync::{Arc, Mutex, PoisonError};
use std::time::Duration;

use hololive_alarm_checker::LiveSource;
use hololive_alarm_core::config::RuntimeConfig;
use hololive_alarm_core::ledger::{self, Publisher};
use hololive_alarm_sources::eventgrade;
use hololive_alarm_sources::subscription::{self, Subscriptions};
use hololive_alarm_youtube::kv::ValkeyKv;
use hololive_alarm_youtube::youtube::engine::{self, Engine};
use hololive_db::postgres::Pool;
use hololive_http::exposition::{Gather, Sources};
use hololive_http::httpserver::{Bound, Extra, Metrics, Router, Running, RuntimeRoutes};
use hololive_http::readiness::{Identity, Probe, postgres_check, responder, valkey_check};
use hololive_shared::failure::{Context, Failure};
use hololive_shared::health::Health;
use hololive_shared::kakaobot;
use hololive_shared::lifecycle::{self, Options, Reporter};
use hololive_shared::metrics::Metric;
use hololive_store::kakaoroom::Catalog;
use hololive_store::template::Renderer;
use hololive_valkey::Valkey;
use tokio::sync::{Notify, watch};
use tokio::time::Instant;
use tokio_util::sync::CancellationToken;
use workercontract::Registry;

use super::egress::{self, Deps};
use super::infra::{DATABASE_POOL, Infrastructure, close_pool, instance_id};
use super::runners::{Assembly, Group, Runner};
use super::workers::{self, Instruments};

pub const RUNTIME_NAME: &str = "alarm-worker";
pub const SHUTDOWN_TIMEOUT: Duration = Duration::from_secs(10);
const INFRA_CLOSE_RESERVE: Duration = Duration::from_secs(4);
const ABANDON_CLOSE: Duration = Duration::from_secs(5);

pub struct Runtime {
    bound: Bound,
    pool: Pool,
    iris: iris_client::Client,
    runners: Vec<Runner>,
}

struct Served {
    pool: Pool,
    valkey: Valkey,
    iris: iris_client::Client,
    registry: Arc<Registry>,
    gather: Gather,
    internal: Extra,
}

pub async fn build<S: LiveSource>(
    config: &RuntimeConfig,
    health: Arc<Health>,
    infra: Infrastructure<S>,
) -> Result<Runtime, Failure> {
    let pool = infra.pool.clone();
    match assemble(config, health, infra).await {
        Ok(runtime) => Ok(runtime),
        Err(error) => {
            let cleanup = close_pool(&pool, Instant::now() + ABANDON_CLOSE)
                .await
                .err();
            Err(Failure::join(std::iter::once(error).chain(cleanup))
                .unwrap_or_else(|| Failure::new("build alarm worker runtime")))
        }
    }
}

async fn assemble<S: LiveSource>(
    config: &RuntimeConfig,
    health: Arc<Health>,
    infra: Infrastructure<S>,
) -> Result<Runtime, Failure> {
    let Infrastructure {
        pool,
        valkey,
        iris,
        kakao,
        holodex,
    } = infra;
    let templates = Renderer::reader(&config.template_snapshot_dir)
        .await
        .context("open published notification templates")?;
    let deps = deps(config, pool, &valkey, iris, kakao);
    let instruments = Instruments::default();
    let engine = youtube_engine(&deps, &instruments, templates.clone())?;
    let mut assembly = Assembly::default();
    let registry = workers::registry(
        &config.profile,
        &instruments,
        deps.store(),
        engine.clone(),
        &mut assembly,
    )
    .context("worker registry")?;
    let (advance, targets) = watch::channel(config.scheduler.target_minutes.clone());
    egress::scheduler(&deps, &mut assembly, holodex, targets);
    runners(&deps, &mut assembly, templates, &engine, &instruments)?;
    let internal = internal_routes(&deps.pool, advance);
    let (runners, gather) = assembly.into_parts();
    let served = Served {
        pool: deps.pool,
        valkey,
        iris: deps.iris,
        registry,
        gather,
        internal,
    };
    serve(config, health, served, runners)
}

fn deps<'a>(
    config: &'a RuntimeConfig,
    pool: Pool,
    valkey: &Valkey,
    iris: iris_client::Client,
    kakao: Option<kakaobot::Sender>,
) -> Deps<'a> {
    let wake = Arc::new(Notify::new());
    Deps {
        config,
        kv: Arc::new(ValkeyKv::new(valkey.clone())),
        rooms: config
            .iris
            .markdown_replies
            .then(|| Arc::new(Catalog::new(pool.clone(), Some(iris.clone())))),
        iris,
        kakao,
        publisher: Publisher::new(
            ledger::Store::new(pool.clone()),
            Arc::clone(&wake),
            config.max_deliveries_per_batch,
        )
        .wakeup(config.profile.alarm_dispatch.wakeup_enabled),
        wake,
        pool,
    }
}

fn youtube_engine(
    deps: &Deps<'_>,
    instruments: &Instruments,
    templates: Renderer,
) -> Result<Engine<ValkeyKv, iris_client::Client>, Failure> {
    let owner = instance_id("youtube-dispatcher").context("create youtube outbox dispatcher")?;
    Engine::new(engine::Parts {
        templates,
        pool: deps.pool.clone(),
        kv: Arc::clone(&deps.kv),
        sender: deps.sender(),
        config: engine::Config::from_policy(&deps.config.profile.youtube_delivery, &owner),
        instrumentation: instruments.youtube_delivery.clone(),
    })
    .context("create youtube outbox dispatcher")
}

fn runners(
    deps: &Deps<'_>,
    assembly: &mut Assembly,
    templates: Renderer,
    engine: &Engine<ValkeyKv, iris_client::Client>,
    instruments: &Instruments,
) -> Result<(), Failure> {
    egress::alarm_dispatch(deps, assembly, templates.clone(), instruments)
        .context("notification egress: alarm dispatch")?;
    egress::maintenance(deps, assembly);
    egress::youtube(deps, assembly, engine, instruments);
    let (publisher, exported) = (deps.publisher.clone(), engine.clone());
    assembly.export(move |families| {
        families.add_count(
            Metric::gauge(
                "hololive_template_generation",
                "Message template generation used by the alarm worker.",
            ),
            &[],
            templates.snapshot().generation.unsigned_abs(),
        );
        families.add_count(
            Metric::counter(
                "hololive_template_refresh_failures_total",
                "Failed reads of the published message templates.",
            ),
            &[],
            templates.refresh_failures(),
        );
        publisher.export(families);
        exported.export(families);
        hololive_holodex::export(families);
    });
    egress::background(deps, assembly).context("background runners")
}

fn internal_routes(
    pool: &Pool,
    advance: watch::Sender<hololive_shared::alarmtiming::Targets>,
) -> Extra {
    let subscriptions = subscription::routes(Arc::new(Subscriptions::new(
        subscription::Store::new(pool.clone()),
        advance,
    )));
    let grades = eventgrade::routes(Arc::new(eventgrade::Repository::new(pool.clone())));
    Arc::new(move |parts| subscriptions(parts).or_else(|| grades(parts)))
}

fn serve(
    config: &RuntimeConfig,
    health: Arc<Health>,
    served: Served,
    runners: Vec<Runner>,
) -> Result<Runtime, Failure> {
    let metrics: Metrics = Sources {
        pools: vec![(DATABASE_POOL.name.to_owned(), served.pool.clone())],
        workers: Some(served.registry),
        extra: vec![served.gather],
    }
    .metrics();
    let probe = Probe {
        identity: Identity::Runtime(RUNTIME_NAME),
        checks: vec![
            postgres_check(served.pool.clone()),
            valkey_check(served.valkey),
        ],
    };
    let runtime_routes = RuntimeRoutes {
        api_key: config.server.api_key.clone(),
        ready: Some(responder(probe.clone(), Arc::clone(&health), false)),
        internal_ready: Some(responder(probe, Arc::clone(&health), true)),
        internal: Some(served.internal),
        ..RuntimeRoutes::default()
    };
    let router = Router::runtime(health, metrics.clone(), runtime_routes);
    let bound = Bound::bind(&config.server, router, metrics).context("http servers")?;
    Ok(Runtime {
        bound,
        pool: served.pool,
        iris: served.iris,
        runners,
    })
}

type Slot = Arc<Mutex<Option<Running>>>;
type Stopping = Pin<Box<dyn Future<Output = Result<(), Failure>> + Send>>;
type Start = Box<dyn FnOnce(CancellationToken, Reporter) + Send>;
type Stop = Box<dyn FnOnce(Instant) -> Stopping + Send>;
type RuntimeOptions = Options<Start, fn(&'static str), Stop>;

impl Runtime {
    pub const fn h3_addr(&self) -> SocketAddr {
        self.bound.h3_addr()
    }

    pub fn metrics_addr(&self) -> Option<SocketAddr> {
        self.bound.metrics_addr()
    }

    pub fn runner_names(&self) -> Vec<&'static str> {
        self.runners.iter().map(Runner::name).collect()
    }

    pub async fn run(self) -> Result<(), Failure> {
        lifecycle::run(self.options()).await
    }

    #[cfg(test)]
    pub(crate) async fn run_until(
        self,
        stop: impl Future<Output = &'static str>,
    ) -> Result<(), Failure> {
        lifecycle::run_until(self.options(), stop).await
    }

    fn options(self) -> RuntimeOptions {
        let Self {
            bound,
            pool,
            iris,
            runners,
        } = self;
        let group = Group::default();
        let running: Slot = Arc::default();
        let (start_group, start_running) = (group.clone(), Arc::clone(&running));
        Options {
            shutdown_timeout: SHUTDOWN_TIMEOUT,
            start: Box::new(move |token: CancellationToken, reporter: Reporter| {
                start(&start_group, runners, &token, &reporter);
                let addr = bound.h3_addr();
                *start_running.lock().unwrap_or_else(PoisonError::into_inner) = Some(bound.start());
                tracing::info!(runtime = RUNTIME_NAME, addr = %addr, "HTTP server started");
            }),
            on_signal: received,
            shutdown: Box::new(move |deadline: Instant| -> Stopping {
                Box::pin(shutdown(deadline, pool, iris, running, group))
            }),
        }
    }
}

fn start(group: &Group, runners: Vec<Runner>, token: &CancellationToken, reporter: &Reporter) {
    let count = runners.len();
    for runner in runners {
        group.spawn(runner, token, reporter);
    }
    tracing::info!(runners = count, "Alarm worker runners started");
}

fn received(signal: &'static str) {
    tracing::info!(runtime = RUNTIME_NAME, signal, "Received shutdown signal");
}

async fn shutdown(
    deadline: Instant,
    pool: Pool,
    iris: iris_client::Client,
    running: Slot,
    group: Group,
) -> Result<(), Failure> {
    let drained_by = deadline
        .checked_sub(INFRA_CLOSE_RESERVE)
        .unwrap_or(deadline);
    let (servers, runners) =
        tokio::join!(stop_servers(&running, drained_by), group.stop(drained_by));
    iris.close().await;
    let database = if servers.is_some() || runners.is_some() {
        tracing::warn!(
            runtime = RUNTIME_NAME,
            "Skipping database pool close while alarm worker borrowers are still running"
        );
        None
    } else {
        close_pool(&pool, deadline).await.err()
    };
    if let Some(failure) = Failure::join([servers, runners, database].into_iter().flatten()) {
        return Err(Failure::wrap("shut down alarm worker", failure));
    }
    tracing::info!(runtime = RUNTIME_NAME, "Shutdown complete");
    Ok(())
}

async fn stop_servers(running: &Slot, deadline: Instant) -> Option<Failure> {
    let servers = running
        .lock()
        .unwrap_or_else(PoisonError::into_inner)
        .take()?;
    let error = servers.shutdown(deadline).await.err()?;
    tracing::error!(error = %error, "alarm worker HTTP shutdown failed");
    Some(error)
}
