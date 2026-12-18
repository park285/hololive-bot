use std::collections::BTreeMap;
use std::future::Future;
use std::pin::Pin;
use std::sync::{Arc, Mutex, MutexGuard, PoisonError};

use hololive_shared::exposition::Gather;
use hololive_shared::failure::Failure;
use hololive_shared::lifecycle::Reporter;
use hololive_shared::metrics::Families;
use hololive_shared::panicguard;
use tokio::time::{Instant, timeout_at};
use tokio_util::sync::CancellationToken;
use tokio_util::task::TaskTracker;

type Job = Pin<Box<dyn Future<Output = ()> + Send>>;
type Launch = Box<dyn FnOnce(CancellationToken) -> Job + Send>;
type Export = Box<dyn Fn(&mut Families) + Send + Sync>;
type Running = Arc<Mutex<BTreeMap<&'static str, usize>>>;

pub struct Runner {
    name: &'static str,
    launch: Launch,
}

impl Runner {
    pub fn new<F, Fut>(name: &'static str, launch: F) -> Self
    where
        F: FnOnce(CancellationToken) -> Fut + Send + 'static,
        Fut: Future<Output = ()> + Send + 'static,
    {
        Self {
            name,
            launch: Box::new(move |token| Box::pin(launch(token))),
        }
    }

    pub const fn name(&self) -> &'static str {
        self.name
    }
}

#[derive(Default)]
pub struct Assembly {
    runners: Vec<Runner>,
    exports: Vec<Export>,
}

impl Assembly {
    pub fn run<F, Fut>(&mut self, name: &'static str, launch: F)
    where
        F: FnOnce(CancellationToken) -> Fut + Send + 'static,
        Fut: Future<Output = ()> + Send + 'static,
    {
        self.runners.push(Runner::new(name, launch));
    }

    pub fn export(&mut self, export: impl Fn(&mut Families) + Send + Sync + 'static) {
        self.exports.push(Box::new(export));
    }

    pub fn names(&self) -> Vec<&'static str> {
        self.runners.iter().map(Runner::name).collect()
    }

    pub fn into_parts(self) -> (Vec<Runner>, Gather) {
        let exports = Arc::new(self.exports);
        let gather: Gather = Arc::new(move |mut families: Families| {
            for export in exports.iter() {
                export(&mut families);
            }
            Box::pin(async move { families })
        });
        (self.runners, gather)
    }
}

#[derive(Clone, Default)]
pub struct Group {
    tasks: TaskTracker,
    running: Running,
}

impl Group {
    pub fn spawn(&self, runner: Runner, token: &CancellationToken, reporter: &Reporter) {
        let Runner { name, launch } = runner;
        *self.lock().entry(name).or_default() += 1;
        let job = launch(token.clone());
        let (group, token, reporter) = (self.clone(), token.clone(), reporter.clone());
        self.tasks.spawn(async move {
            let outcome = panicguard::guard(name, job).await;
            group.finished(name);
            match outcome {
                Ok(()) if token.is_cancelled() => {}
                Ok(()) => tracing::info!(runner = name, "alarm worker runner returned"),
                Err(recovered) => reporter.report(Failure::wrap(
                    format!("alarm worker runner {name} stopped"),
                    recovered,
                )),
            }
        });
    }

    pub async fn stop(&self, deadline: Instant) -> Option<Failure> {
        self.tasks.close();
        if timeout_at(deadline, self.tasks.wait()).await.is_ok() {
            return None;
        }
        let pending: Vec<&str> = self.lock().keys().copied().collect();
        tracing::error!(runners = ?pending, "alarm worker runners did not stop in time");
        Some(Failure::new(format!(
            "alarm worker runners did not stop before the deadline: {}",
            pending.join(", ")
        )))
    }

    fn finished(&self, name: &'static str) {
        let mut running = self.lock();
        if let Some(count) = running.get_mut(name) {
            *count -= 1;
            if *count == 0 {
                running.remove(name);
            }
        }
    }

    fn lock(&self) -> MutexGuard<'_, BTreeMap<&'static str, usize>> {
        self.running.lock().unwrap_or_else(PoisonError::into_inner)
    }
}
