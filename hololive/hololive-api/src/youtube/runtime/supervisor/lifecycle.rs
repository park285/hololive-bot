use std::future::Future;
use std::sync::Arc;
use std::time::Duration;

use hololive_shared::panicguard::guard;
use tokio::task::JoinSet;
use tokio::time::{Instant, timeout_at};
use workercontract::WorkerGuard;

use super::super::Stop;
use super::super::error::Error;
use super::super::store::{Project, Store};
use super::Supervisor;
use super::consume::WORKER_TASK;

#[derive(Default)]
pub(in super::super) struct Tasks<'a> {
    loops: JoinSet<()>,
    claim: JoinSet<()>,
    workers: JoinSet<()>,
    background: JoinSet<()>,
    running: Option<WorkerGuard<'a>>,
}

#[cfg(test)]
impl Tasks<'_> {
    pub(in super::super) fn spawn_worker_for_test(
        &mut self,
        task: impl Future<Output = ()> + Send + 'static,
    ) {
        self.workers.spawn(task);
    }

    pub(in super::super) fn spawn_claim_for_test(
        &mut self,
        task: impl Future<Output = ()> + Send + 'static,
    ) {
        self.claim.spawn(task);
    }
}

async fn join_until(set: &mut JoinSet<()>, deadline: Instant) -> bool {
    timeout_at(deadline, async { while set.join_next().await.is_some() {} })
        .await
        .is_ok()
}

async fn settle(set: &mut JoinSet<()>, deadline: Instant, owner: &'static str) -> Option<Error> {
    if join_until(set, deadline).await {
        return None;
    }
    set.shutdown().await;
    Some(Error::Join(owner))
}

impl<S: Store> Supervisor<S> {
    pub(in super::super) async fn run<P: Project>(
        self: Arc<Self>,
        projector: P,
        shutdown: Stop,
    ) -> Result<(), Error> {
        let mut tasks = Tasks::default();
        self.start(&mut tasks, projector);
        tokio::select! {
            () = shutdown.stopped() => {}
            () = self.stop.cancelled() => {}
        }
        self.stop.cancel();
        let stopped = self.shutdown(tasks, shutdown.deadline()).await;
        let mut failures = self.take_failures();
        failures.extend(stopped);
        if failures.is_empty() {
            Ok(())
        } else {
            Err(Error::Stopped(failures))
        }
    }

    fn start<'a, P: Project>(self: &'a Arc<Self>, tasks: &mut Tasks<'a>, projector: P) {
        let sampler = Arc::clone(&self.shared.sampler);
        self.spawn_raced(
            &mut tasks.background,
            "source-observation-queue-sampler",
            async move {
                sampler.run().await;
                Ok(())
            },
        );
        self.shared.begin();
        if !self.shared.config.enabled {
            return;
        }
        let workers = self.shared.config.consumer_workers;
        tasks.running = Some(
            self.shared
                .tracker
                .start_workers(u64::try_from(workers).unwrap_or(u64::MAX)),
        );
        for _ in 0..workers {
            let worker = Arc::clone(self).run_worker();
            self.spawn(&mut tasks.workers, WORKER_TASK, worker);
        }
        let claim = Arc::clone(self).run_claim_loop();
        self.spawn(&mut tasks.claim, "youtube-claim-loop", claim);
        self.start_loops(&mut tasks.loops, projector);
    }

    fn start_loops<P: Project>(self: &Arc<Self>, loops: &mut JoinSet<()>, projector: P) {
        let projection = Arc::clone(self).run_projection_loop(projector);
        self.spawn_raced(loops, "youtube-projection-loop", projection);
        let queue = Arc::clone(self).run_queue_observation_loop();
        self.spawn_raced(loops, "youtube-queue-observation-loop", queue);
        if self.shared.config.live_end_finalizer.enabled {
            let live_end = Arc::clone(self).run_live_end_loop();
            self.spawn_raced(loops, "youtube-live-end-loop", live_end);
        }
        let retention = Arc::clone(self).run_retention_loop();
        self.spawn(loops, "youtube-retention-loop", retention);
    }

    fn spawn_raced(
        self: &Arc<Self>,
        set: &mut JoinSet<()>,
        name: &'static str,
        body: impl Future<Output = Result<(), Error>> + Send + 'static,
    ) {
        let stop = self.stop.clone();
        let raced = async move {
            tokio::select! {
                biased;
                () = stop.cancelled() => Ok(()),
                result = body => result,
            }
        };
        self.spawn(set, name, raced);
    }

    fn spawn(
        self: &Arc<Self>,
        set: &mut JoinSet<()>,
        name: &'static str,
        body: impl Future<Output = Result<(), Error>> + Send + 'static,
    ) {
        let supervisor = Arc::clone(self);
        set.spawn(async move {
            match guard(name, body).await {
                Ok(Ok(())) => {}
                Ok(Err(error)) => supervisor.fail(error),
                Err(source) => supervisor.fail(Error::Panicked { task: name, source }),
            }
        });
    }

    async fn shutdown(&self, mut tasks: Tasks<'_>, outer: Option<Instant>) -> Vec<Error> {
        self.shared.halt();
        let transaction = self.shared.config.transaction_timeout;
        let deadline = phase_end(self.shared.config.shutdown_timeout, outer, transaction * 2);
        let mut failures = join_producers(&mut tasks, deadline).await;
        let claim_deadline = phase_end(transaction, outer, transaction);
        if let Some(error) =
            settle(&mut tasks.claim, claim_deadline, "youtube claim producer").await
        {
            failures.push(error);
        }
        let release_deadline = phase_end(transaction, outer, Duration::ZERO);
        failures.extend(self.release(release_deadline).await);
        self.shared.remove();
        failures
    }

    #[cfg(test)]
    pub(in crate::youtube::runtime) async fn shutdown_for_test(
        &self,
        tasks: Tasks<'_>,
        outer: Option<Instant>,
    ) -> Vec<Error> {
        self.shutdown(tasks, outer).await
    }
}

fn phase_end(budget: Duration, outer: Option<Instant>, reserve: Duration) -> Instant {
    let now = Instant::now();
    let own = now + budget;
    outer.map_or(own, |outer| {
        own.min(now + outer.saturating_duration_since(now).saturating_sub(reserve))
    })
}

async fn join_producers(tasks: &mut Tasks<'_>, deadline: Instant) -> Vec<Error> {
    let mut failures = Vec::new();
    failures.extend(settle(&mut tasks.loops, deadline, "youtube supervisor loops").await);
    failures.extend(settle(&mut tasks.workers, deadline, "youtube workers").await);
    drop(tasks.running.take());
    failures.extend(settle(&mut tasks.background, deadline, "youtube background tasks").await);
    failures
}
