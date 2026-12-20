pub mod durable;
pub mod imagehost;
pub mod metrics;
pub mod server;
pub mod shortlink;
pub mod streampage;
#[cfg(test)]
mod tests;
pub mod webhook;

use std::num::NonZeroU32;
use std::path::Path;
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};
use std::time::Duration;

use envutil::Env;
use hololive_api_shared::acl::Acl;
use hololive_api_shared::alarmhttp;
use hololive_api_shared::gemini;
use hololive_api_shared::officialidentity::Directory;
use hololive_bot_commands::formatter::{Formatter, REQUIRED_MESSAGE_STRINGS};
use hololive_bot_commands::messaging::{Adapter, ErrorKey};
use hololive_bot_durability::durability::{
    OfficialImageRepository, ReplyInsertOutcome, ReplyOutboxRepository, ReplyPolicy, Store,
    WebhookNonceStore, official_images_path, store_path,
};
use hololive_db::postgres::Pool;
use hololive_http::exposition::Gather;
use hololive_http::httpserver::{self, Bound, Running};
use hololive_shared::failure::{Context, Failure, render};
use hololive_shared::health::Health;
use hololive_shared::lifecycle::{Reporter, ShutdownReport, Supervisor, join_by};
use hololive_shared::metrics::Families;
use hololive_store::messagestrings::{
    CALENDAR_KEYS, Key, MessageStrings, NAMESPACE_ERROR, Requirements,
};
use hololive_store::template::Renderer;
use hololive_valkey::Valkey;
use iris_client::Client as IrisClient;
use kakaotalk_bot::BotToken;
use kakaotalk_bot_runtime::Sender as OfficialSender;
use templates_sqlite::SqliteStore;
use tokio::sync::Notify;
use tokio::task::JoinSet;
use tokio::time::Instant;
use tokio_util::sync::CancellationToken;
use workercontract::{Counters, ProfileFileChecker, Registration};

use crate::bot::broadcasttypedecision::{self, GeminiJudge, PgStore, ThumbnailDownloader};
use crate::bot::official;
use crate::bot::orchestration::transport::{ObservedReplyOutbox, OutboxWriteObserver};
use crate::bot::orchestration::{BotConfig, BotDependencies, ProdBot};
use crate::config::{BotPlaneConfig, WORKER_BOT_REPLY_OUTBOX, WORKER_BOT_WEBHOOK_INBOX};

use durable::{
    DurableConfig, DurableRepos, DurableRuntime, DurableState, DurableStateInit, RunningDurable,
};
use metrics::{DurableMetrics, WebhookMetrics};
use server::ServerInputs;
use webhook::{AcceptFn, DurableAdmitter, HandlerParams, WebhookHandler};

pub struct Dependencies {
    pub pool: Pool,
    pub valkey: Arc<Valkey>,
    pub acl: Arc<Acl>,
    pub holodex: Arc<hololive_holodex::Provider>,
    pub health: Arc<Health>,
}

type ProdDurableState = DurableState<ProdBot, IrisClient>;
type ProdDurableRuntime = DurableRuntime<ProdBot, IrisClient>;
type BroadcastDecisionWorker =
    broadcasttypedecision::Worker<PgStore, GeminiJudge, ThumbnailDownloader>;

pub struct BotPlane {
    config: BotPlaneConfig,
    pool: Pool,
    valkey: Arc<Valkey>,
    holodex: Arc<hololive_holodex::Provider>,
    health: Arc<Health>,
    iris_client: Arc<IrisClient>,
    bot: Arc<ProdBot>,
    stores: BotStores,
    durable: ProdDurableRuntime,
    webhook: Arc<WebhookHandler>,
    official_gateway: Option<official::Gateway>,
    closing: Arc<AtomicBool>,
    broadcast_decisions: Option<BroadcastDecisionWorker>,
    durable_metrics: Arc<DurableMetrics>,
    webhook_metrics: Arc<WebhookMetrics>,
}

impl BotPlane {
    pub async fn build(
        config: &BotPlaneConfig,
        env: &Env,
        deps: Dependencies,
    ) -> Result<Self, Failure> {
        let stores = BotStores::open(config, env).await?;
        match build_inner(config, deps, &stores) {
            Ok(plane) => Ok(plane),
            Err(error) => Err(with_cleanup(error, stores.close().await)),
        }
    }

    pub fn bot(&self) -> Arc<ProdBot> {
        Arc::clone(&self.bot)
    }

    pub fn iris_client(&self) -> Arc<IrisClient> {
        Arc::clone(&self.iris_client)
    }

    pub fn worker_registrations(&self) -> Vec<Registration> {
        self.durable.worker_registrations()
    }

    pub fn export_metrics(&self, families: &mut Families) {
        self.bot.render_metrics().export(families);
        self.bot.fallback_metrics().export(families);
        self.durable_metrics.export(families);
        self.webhook_metrics.export(families);
    }

    pub fn metrics_gatherer(&self) -> Gather {
        let render = self.bot.render_metrics();
        let fallback = self.bot.fallback_metrics();
        let durable = Arc::clone(&self.durable_metrics);
        let webhook = Arc::clone(&self.webhook_metrics);
        Arc::new(move |mut families: Families| {
            let render = Arc::clone(&render);
            let fallback = Arc::clone(&fallback);
            let durable = Arc::clone(&durable);
            let webhook = Arc::clone(&webhook);
            Box::pin(async move {
                render.export(&mut families);
                fallback.export(&mut families);
                durable.export(&mut families);
                webhook.export(&mut families);
                families
            })
        })
    }

    pub async fn bind_http(
        self,
        metrics: httpserver::Metrics,
        checker: Option<Arc<ProfileFileChecker>>,
    ) -> Result<BotRuntime, Failure> {
        let bound = server::bind_servers(
            &ServerInputs {
                config: self.config.clone(),
                pool: self.pool.clone(),
                valkey: Arc::clone(&self.valkey).as_ref().clone(),
                holodex: Arc::clone(&self.holodex),
                durable: self.stores.durable.clone(),
                images: self.stores.images.clone().map(OfficialImageRepository::new),
                health: Arc::clone(&self.health),
                webhook: Arc::clone(&self.webhook),
                closing: Arc::clone(&self.closing),
            },
            metrics,
        );
        match bound {
            Ok(bound) => Ok(BotRuntime {
                plane: self,
                bound,
                checker,
            }),
            Err(error) => Err(with_cleanup(error, self.close().await)),
        }
    }

    pub async fn close(self) -> Result<(), Failure> {
        let closed = self.stores.close().await;
        self.iris_client.close().await;
        closed
    }
}

fn with_cleanup(error: Failure, cleanup: Result<(), Failure>) -> Failure {
    match cleanup {
        Ok(()) => error,
        Err(cleanup) => Failure::new(format!("{}\n{}", render(&error), render(&cleanup))),
    }
}

async fn open_durable_store(env: &Env) -> Result<Store, Failure> {
    let path = store_path(env).context("load bot durable store path")?;
    Store::open(path).await.context("open bot durable store")
}

async fn open_official_image_store(
    config: &BotPlaneConfig,
    env: &Env,
) -> Result<Option<Store>, Failure> {
    if config.kakao_bot_token.expose().trim().is_empty()
        || config.kakao_bot_image_base_url.trim().is_empty()
    {
        return Ok(None);
    }
    let path = store_path(env).context("load bot durable store path")?;
    Store::open_official_images(official_images_path(&path))
        .await
        .map(Some)
        .context("open kakao official image store")
}

async fn close_stores(durable: &Store, images: Option<&Store>) -> Result<(), Failure> {
    let images_closed = match images {
        Some(images) => images
            .close()
            .await
            .context("close kakao official image store"),
        None => Ok(()),
    };
    let durable_closed = durable.close().await.context("close bot durable store");
    match (images_closed, durable_closed) {
        (Ok(()), closed) => closed,
        (Err(error), Ok(())) => Err(error),
        (Err(images), Err(durable)) => Err(with_cleanup(durable, Err(images))),
    }
}

#[derive(Clone)]
struct BotStores {
    durable: Store,
    images: Option<Store>,
    templates: SqliteStore,
}

impl BotStores {
    async fn open(config: &BotPlaneConfig, env: &Env) -> Result<Self, Failure> {
        let paths = crate::template_store::Paths::load(env)?;
        let durable = open_durable_store(env).await?;
        let images = match open_official_image_store(config, env).await {
            Ok(images) => images,
            Err(error) => {
                return Err(with_cleanup(
                    error,
                    durable.close().await.context("close bot durable store"),
                ));
            }
        };
        match paths.open().await {
            Ok(templates) => Ok(Self {
                durable,
                images,
                templates,
            }),
            Err(error) => Err(with_cleanup(
                error,
                close_stores(&durable, images.as_ref()).await,
            )),
        }
    }

    async fn close(&self) -> Result<(), Failure> {
        let closed = close_stores(&self.durable, self.images.as_ref()).await;
        let templates = self
            .templates
            .close()
            .await
            .context("close template database");
        match closed {
            Ok(()) => templates,
            Err(error) => Err(with_cleanup(error, templates)),
        }
    }
}

fn build_inner(
    config: &BotPlaneConfig,
    deps: Dependencies,
    stores: &BotStores,
) -> Result<BotPlane, Failure> {
    let iris_client = Arc::new(config.iris.client()?);
    let official_token = official_token(config)?;
    let official_sender = official_sender(official_token.as_ref())?;
    let official_images = stores
        .images
        .as_ref()
        .map(|store| official_image_host(config, store));
    let alarm = Arc::new(connect_alarm_client(config)?);
    let broadcast_decisions = build_broadcast_worker(&deps.pool, config)?;
    let renderer = Renderer::new(stores.templates.snapshot());
    let strings = Arc::new(load_message_strings(&renderer)?);
    let outbox_wake = Arc::new(Notify::new());
    let outbox_totals = Arc::new(Counters::default());
    let (outbox_repo, observed_outbox) =
        build_observed_outbox(&stores.durable, config, &outbox_wake, &outbox_totals)?;
    let bot = build_prod_bot(BotBuildInput {
        config,
        deps: &deps,
        iris_client: &iris_client,
        alarm: &alarm,
        strings: &strings,
        renderer,
        observed_outbox,
        official_images,
    })?;
    let durable_metrics = Arc::new(DurableMetrics::default());
    let webhook_metrics = Arc::new(WebhookMetrics::default());
    let durable = DurableRuntime::new(build_durable_state(DurableBuildInput {
        config,
        store: &stores.durable,
        outbox_repo,
        bot: &bot,
        iris_client: &iris_client,
        official: official_sender,
        outbox_wake,
        outbox_totals,
        metrics: &durable_metrics,
    })?);
    assemble_plane(PlaneAssemblyInput {
        config,
        deps,
        stores,
        iris_client,
        bot,
        durable,
        official_token,
        broadcast_decisions,
        durable_metrics,
        webhook_metrics,
    })
}

struct PlaneAssemblyInput<'a> {
    config: &'a BotPlaneConfig,
    deps: Dependencies,
    stores: &'a BotStores,
    iris_client: Arc<IrisClient>,
    bot: Arc<ProdBot>,
    durable: ProdDurableRuntime,
    official_token: Option<BotToken>,
    broadcast_decisions: Option<BroadcastDecisionWorker>,
    durable_metrics: Arc<DurableMetrics>,
    webhook_metrics: Arc<WebhookMetrics>,
}

fn assemble_plane(input: PlaneAssemblyInput<'_>) -> Result<BotPlane, Failure> {
    let webhook = build_bot_webhook(WebhookBuildInput {
        config: input.config,
        store: &input.stores.durable,
        durable: &input.durable,
        bot: &input.bot,
        metrics: &input.webhook_metrics,
    })?;
    let official_gateway = input.official_token.map(|token| {
        let sink = official::InboxSink::new(
            InboxRepositoryAlias::new(input.stores.durable.clone()),
            input.durable.inbox_wake(),
            input.durable.inbox_totals(),
        );
        official::Gateway::new(token, Arc::new(sink))
    });
    Ok(BotPlane {
        config: input.config.clone(),
        pool: input.deps.pool,
        valkey: input.deps.valkey,
        holodex: input.deps.holodex,
        health: input.deps.health,
        iris_client: input.iris_client,
        bot: input.bot,
        stores: input.stores.clone(),
        durable: input.durable,
        webhook,
        official_gateway,
        closing: Arc::new(AtomicBool::new(false)),
        broadcast_decisions: input.broadcast_decisions,
        durable_metrics: input.durable_metrics,
        webhook_metrics: input.webhook_metrics,
    })
}

fn official_token(config: &BotPlaneConfig) -> Result<Option<BotToken>, Failure> {
    let raw = config.kakao_bot_token.expose().trim();
    if raw.is_empty() {
        return Ok(None);
    }
    BotToken::new(raw)
        .map(Some)
        .map_err(|error| Failure::wrap("parse KAKAO_BOT_TOKEN", error))
}

fn official_image_host(config: &BotPlaneConfig, store: &Store) -> Arc<official::ImageHost> {
    Arc::new(official::ImageHost::new(
        OfficialImageRepository::new(store.clone()),
        &config.kakao_bot_image_base_url,
    ))
}

fn official_sender(token: Option<&BotToken>) -> Result<Option<OfficialSender>, Failure> {
    token
        .map(|token| {
            kakaotalk_bot::Client::new(token.clone())
                .map(OfficialSender::from_client)
                .map_err(|error| Failure::wrap("build kakao official client", error))
        })
        .transpose()
}

fn connect_alarm_client(config: &BotPlaneConfig) -> Result<alarmhttp::Client, Failure> {
    let url = config.alarm_service_url.trim();
    if url.is_empty() {
        return Err(Failure::new(
            "alarm provider URL (ALARM_INTERNAL_URL) is required",
        ));
    }
    alarmhttp::Client::connect(
        url,
        config.server.api_key.expose(),
        alarmhttp::Trust {
            ca_cert_file: Path::new(&config.internal_h3.ca_cert_file),
            server_name: &config.internal_h3.server_name,
        },
    )
    .map_err(|error| Failure::wrap("configure alarm worker client", error))
}

fn build_broadcast_worker(
    pool: &Pool,
    config: &BotPlaneConfig,
) -> Result<Option<BroadcastDecisionWorker>, Failure> {
    let key_file = config.broadcast_type_gemini_key_file.trim();
    if key_file.is_empty() {
        return Ok(None);
    }
    let key =
        gemini::load_api_key(Path::new(key_file)).context("load broadcast type gemini api key")?;
    BroadcastDecisionWorker::new(pool.clone(), key)
        .map(Some)
        .context("build broadcast type decision worker")
}

fn load_message_strings(renderer: &Renderer) -> Result<MessageStrings, Failure> {
    let strings = renderer.strings().context("load bot message strings")?;
    let mut keys: Vec<Key> = REQUIRED_MESSAGE_STRINGS.keys.to_vec();
    keys.extend_from_slice(&CALENDAR_KEYS);
    for err_key in ErrorKey::ALL {
        keys.push(Key {
            namespace: NAMESPACE_ERROR,
            name: err_key.as_str(),
            args: 0,
        });
    }
    let reqs = Requirements {
        keys: &keys,
        namespaces: REQUIRED_MESSAGE_STRINGS.namespaces,
    };
    strings
        .validate(&reqs)
        .context("validate bot message strings")?;
    Ok(strings)
}

fn build_observed_outbox(
    store: &Store,
    config: &BotPlaneConfig,
    outbox_wake: &Arc<Notify>,
    outbox_totals: &Arc<Counters>,
) -> Result<(ReplyOutboxRepository, ObservedReplyOutbox), Failure> {
    let outbox_cfg = config.api_worker_profile.bot_reply_outbox;
    let max_attempts = nonzero_u32(outbox_cfg.max_attempts, "bot_reply_outbox.max_attempts")?;
    let horizon =
        Duration::from_millis(u64::try_from(outbox_cfg.automatic_replay_horizon_ms).unwrap_or(1));
    let policy = ReplyPolicy::new(max_attempts, horizon).context("build reply outbox policy")?;
    let repo = ReplyOutboxRepository::new(store.clone(), policy);
    let wake = Arc::clone(outbox_wake);
    let totals = Arc::clone(outbox_totals);
    let on_write: OutboxWriteObserver = Arc::new(move |outcome| match outcome {
        Ok(ReplyInsertOutcome::Inserted) => {
            totals.record_admission(workercontract::AdmissionResult::Accepted);
            wake.notify_one();
        }
        Ok(ReplyInsertOutcome::AlreadyRecorded) => {
            totals.record_admission(workercontract::AdmissionResult::Duplicate);
        }
        Ok(ReplyInsertOutcome::PayloadDiverged) => {
            totals.record_admission(workercontract::AdmissionResult::Duplicate);
            tracing::warn!("reply outbox replay payload diverged; dispatching the stored payload");
        }
        Err(error) => {
            totals.record_admission(error.admission());
        }
    });
    let observed = ObservedReplyOutbox::with_observer(repo.clone(), on_write);
    Ok((repo, observed))
}

struct BotBuildInput<'a> {
    config: &'a BotPlaneConfig,
    deps: &'a Dependencies,
    iris_client: &'a Arc<IrisClient>,
    alarm: &'a Arc<alarmhttp::Client>,
    strings: &'a Arc<MessageStrings>,
    renderer: Renderer,
    observed_outbox: ObservedReplyOutbox,
    official_images: Option<Arc<official::ImageHost>>,
}

fn build_prod_bot(input: BotBuildInput<'_>) -> Result<Arc<ProdBot>, Failure> {
    let formatter = Arc::new(Formatter::new(
        &input.config.bot.prefix,
        input.renderer,
        (**input.strings).clone(),
        input.config.bot.see_more_fold,
    ));
    let iris_base_url = input.config.iris.base_url()?;
    let bot = ProdBot::new(BotDependencies {
        config: BotConfig {
            bot_self_user: input.config.bot.self_user.clone(),
            iris_base_url,
            calendar_entry_cache_ttl: input.config.bot.calendar_entry_cache_ttl,
            markdown_replies: input.config.bot.markdown_replies,
        },
        iris_client: Arc::clone(input.iris_client),
        reply_outbox: input.observed_outbox,
        adapter: Adapter::new(&input.config.bot.prefix),
        formatter,
        message_strings: Arc::clone(input.strings),
        cache: Arc::clone(&input.deps.valkey),
        pool: input.deps.pool.clone(),
        directory: Arc::new(Directory::new(input.deps.pool.clone())),
        holodex: Arc::clone(&input.deps.holodex),
        alarm: Arc::clone(input.alarm),
        event_grades: Some(Arc::clone(input.alarm)),
        acl: Arc::clone(&input.deps.acl),
        official_images: input.official_images,
    })
    .context("create bot orchestration")?;
    Ok(Arc::new(bot))
}

struct DurableBuildInput<'a> {
    config: &'a BotPlaneConfig,
    store: &'a Store,
    outbox_repo: ReplyOutboxRepository,
    bot: &'a Arc<ProdBot>,
    iris_client: &'a Arc<IrisClient>,
    official: Option<OfficialSender>,
    outbox_wake: Arc<Notify>,
    outbox_totals: Arc<Counters>,
    metrics: &'a Arc<DurableMetrics>,
}

fn build_durable_state(input: DurableBuildInput<'_>) -> Result<Arc<ProdDurableState>, Failure> {
    let workers = &input.config.api_worker_profile.loaded.profile().workers;
    let inbox_profile = &workers[WORKER_BOT_WEBHOOK_INBOX];
    let outbox_profile = &workers[WORKER_BOT_REPLY_OUTBOX];
    let handler_timeout = inbox_profile
        .executor
        .attempt_timeout
        .fixed_duration()
        .unwrap_or_else(|| Duration::from_secs(30));
    let dispatch_budget = outbox_profile
        .executor
        .attempt_timeout
        .fixed_duration()
        .unwrap_or_else(|| Duration::from_secs(30));
    let inbox_cfg = input.config.api_worker_profile.bot_webhook_inbox;
    let outbox_cfg = input.config.api_worker_profile.bot_reply_outbox;
    let config = DurableConfig {
        inbox_workers: inbox_profile.executor.configured_workers,
        outbox_workers: outbox_profile.executor.configured_workers,
        inbox_enabled: inbox_profile.executor.enabled,
        outbox_enabled: outbox_profile.executor.enabled,
        handler_timeout,
        dispatch_budget,
        outbox_claim_lease: ms(outbox_cfg.claim_lease_ms),
        heartbeat_every: ms(inbox_cfg.heartbeat_interval_ms),
        claim_lease: ms(inbox_cfg.claim_lease_ms),
        ownership_safety_margin: ms(inbox_cfg.ownership_safety_margin_ms),
        heartbeat_retry_delay: Duration::from_millis(250),
        heartbeat_attempt_budget: Duration::from_secs(5),
        inbox_poll_every: ms(inbox_cfg.poll_interval_ms),
        outbox_poll_every: ms(outbox_cfg.poll_interval_ms),
        maintenance_every: ms(inbox_cfg.maintenance_interval_ms),
        inbox_retry_after: ms(inbox_cfg.retry_after_ms),
        outbox_retry_after: ms(outbox_cfg.retry_after_ms),
        inbox_max_attempts: nonzero_u32(inbox_cfg.max_attempts, "bot_webhook_inbox.max_attempts")?,
        outbox_max_attempts: nonzero_u32(outbox_cfg.max_attempts, "bot_reply_outbox.max_attempts")?,
        settlement_timeout: ms(inbox_cfg.settlement_timeout_ms),
        terminal_retention: ms(inbox_cfg.terminal_retention_ms),
        manual_review_retention: ms(outbox_cfg.manual_review_retention_ms),
    };
    let repos = DurableRepos::new(input.store, input.outbox_repo);
    Ok(DurableState::new(DurableStateInit {
        config,
        repos,
        bot: Arc::clone(input.bot),
        iris: Arc::clone(input.iris_client),
        official: input.official,
        outbox_wake: input.outbox_wake,
        outbox_totals: input.outbox_totals,
        metrics: Arc::clone(input.metrics),
    }))
}

#[derive(Clone, Copy)]
struct WebhookBuildInput<'a> {
    config: &'a BotPlaneConfig,
    store: &'a Store,
    durable: &'a ProdDurableRuntime,
    bot: &'a Arc<ProdBot>,
    metrics: &'a Arc<WebhookMetrics>,
}

fn build_bot_webhook(input: WebhookBuildInput<'_>) -> Result<Arc<WebhookHandler>, Failure> {
    let checker = Arc::clone(input.bot);
    let accept: AcceptFn = Arc::new(move |message| checker.accepts_message(message));
    let admitter = DurableAdmitter::new(
        InboxRepositoryAlias::new(input.store.clone()),
        input.durable.inbox_wake(),
        Some(accept),
        input.durable.inbox_totals(),
    );
    webhook::build_handler(HandlerParams {
        token: input.config.iris_webhook_token.expose(),
        webhook: input.config.webhook,
        admitter,
        nonce_store: WebhookNonceStore::new(input.store.clone()),
        metrics: input.metrics,
    })
}

type InboxRepositoryAlias = hololive_bot_durability::durability::InboxRepository;

pub struct BotRuntime {
    plane: BotPlane,
    bound: Bound,
    checker: Option<Arc<ProfileFileChecker>>,
}

impl BotRuntime {
    pub fn start(self, reporter: &Reporter) -> RunningBotRuntime {
        let shutdown = CancellationToken::new();
        let supervisor = Supervisor::new(&shutdown, reporter);
        let mut tasks = JoinSet::new();
        let durable = self.plane.durable.start(reporter);
        if let Some(checker) = self.checker {
            let stop = shutdown.clone();
            supervisor.spawn(&mut tasks, "bot-worker-profile-checker", async move {
                let _ = stop.run_until_cancelled(checker.run()).await;
                Ok(())
            });
        }
        spawn_bot_tasks(&mut tasks, &self.plane.bot, &supervisor);
        if let Some(gateway) = self.plane.official_gateway {
            let stop = shutdown.clone();
            supervisor.spawn(&mut tasks, "bot-kakao-official-gateway", async move {
                gateway.run(stop).await;
                Ok(())
            });
        }
        if let Some(mut worker) = self.plane.broadcast_decisions {
            let stop = shutdown.clone();
            supervisor.spawn(&mut tasks, "bot-broadcast-type-decision", async move {
                Box::pin(worker.run(stop)).await;
                Ok(())
            });
        }
        let h3_addr = self.bound.h3_addr();
        let http = self.bound.start();
        tracing::info!(addr = %h3_addr, "HTTP server started");
        RunningBotRuntime {
            closing: self.plane.closing,
            webhook: self.plane.webhook,
            durable: Some(durable),
            stores: self.plane.stores,
            iris_client: self.plane.iris_client,
            shutdown,
            tasks,
            http,
        }
    }
}

fn spawn_bot_tasks(tasks: &mut JoinSet<()>, bot: &Arc<ProdBot>, supervisor: &Supervisor) {
    let b1 = Arc::clone(bot);
    let s1 = supervisor.stop().clone();
    supervisor.spawn(tasks, "bot-runtime", async move {
        match Box::pin(b1.start(&s1)).await {
            Err(error) if !s1.is_cancelled() => Err(Failure::wrap("bot lifecycle", error)),
            _ => Ok(()),
        }
    });
    let b2 = Arc::clone(bot);
    let s2 = supervisor.stop().clone();
    supervisor.spawn(tasks, "bot-schedule-poster-notices", async move {
        Box::pin(b2.run_schedule_notices(&s2)).await;
        Ok(())
    });
    let b3 = Arc::clone(bot);
    let s3 = supervisor.stop().clone();
    supervisor.spawn(tasks, "bot-card-prerender", async move {
        Box::pin(b3.run_card_prerender(&s3)).await;
        Ok(())
    });
}

pub struct RunningBotRuntime {
    closing: Arc<AtomicBool>,
    webhook: Arc<WebhookHandler>,
    durable: Option<RunningDurable>,
    stores: BotStores,
    iris_client: Arc<IrisClient>,
    shutdown: CancellationToken,
    tasks: JoinSet<()>,
    http: Running,
}

impl RunningBotRuntime {
    pub fn iris_client(&self) -> Arc<IrisClient> {
        Arc::clone(&self.iris_client)
    }

    pub async fn shutdown(self, deadline: Instant) -> ShutdownReport {
        let Self {
            closing,
            webhook,
            durable,
            stores,
            iris_client: _,
            shutdown,
            mut tasks,
            http,
        } = self;
        closing.store(true, Ordering::Release);
        shutdown.cancel();
        let front = async {
            let http_res = http.shutdown(deadline).await;
            let grace = deadline.saturating_duration_since(Instant::now());
            let webhook_res = webhook
                .close_within(grace)
                .await
                .context("close Iris webhook handler");
            (http_res, webhook_res)
        };
        let durable_stop = async {
            match durable {
                Some(durable) => durable.stop(deadline).await,
                None => true,
            }
        };
        let ((http_res, webhook_res), durable_ok, tasks_ok) =
            tokio::join!(front, durable_stop, join_by(&mut tasks, deadline));
        let joined = http_res.is_ok() && webhook_res.is_ok() && durable_ok && tasks_ok;
        let mut errors = Vec::new();
        errors.extend(http_res.err());
        errors.extend(webhook_res.err());
        collect_timeout_errors(&mut errors, durable_ok, tasks_ok);
        finalize_shutdown(joined, &stores, errors).await
    }
}

fn collect_timeout_errors(errors: &mut Vec<Failure>, durable_ok: bool, tasks_ok: bool) {
    if !durable_ok {
        errors.push(Failure::new("wait for durable workers: deadline exceeded"));
    }
    if !tasks_ok {
        errors.push(Failure::new("join bot background tasks: deadline exceeded"));
    }
}

async fn finalize_shutdown(
    joined: bool,
    stores: &BotStores,
    mut errors: Vec<Failure>,
) -> ShutdownReport {
    if !joined {
        errors.push(Failure::new(
            "close bot runtime: resource users have not stopped",
        ));
        return ShutdownReport { joined, errors };
    }
    if let Err(error) = stores.close().await {
        errors.push(error);
    }
    ShutdownReport { joined, errors }
}

fn ms(raw: i64) -> Duration {
    Duration::from_millis(u64::try_from(raw).unwrap_or(0))
}

fn nonzero_u32(raw: i64, name: &str) -> Result<NonZeroU32, Failure> {
    u32::try_from(raw)
        .ok()
        .and_then(NonZeroU32::new)
        .ok_or_else(|| Failure::new(format!("{name} must be a positive u32")))
}
