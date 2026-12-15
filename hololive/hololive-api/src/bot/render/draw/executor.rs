use std::cmp::Reverse;
use std::collections::VecDeque;
use std::sync::{Arc, Condvar, Mutex, MutexGuard, PoisonError};
use std::thread;
use std::time::Instant;

use hololive_render::schedulecard::{MAX_CONCURRENT_RENDERS, PageTask};
use hololive_shared::panicguard::{self, Offloaded};
use tokio::sync::{Semaphore, SemaphorePermit, oneshot};

use super::Demand;

const PER_PRIORITY: usize = 8;
const PROMOTION_INTERVAL: u64 = 8;

type Work = Box<dyn FnOnce(&Queue, &Demand) + Send>;

#[derive(Clone)]
pub(in crate::bot) struct RenderExecutor(Arc<Pool>);

struct Pool {
    queue: Arc<Queue>,
    admission: [Semaphore; 3],
}

struct Queue {
    state: Mutex<State>,
    ready: Condvar,
    capacity: usize,
}

#[derive(Default)]
struct State {
    workers: usize,
    active: [Option<Demand>; MAX_CONCURRENT_RENDERS],
    closed: bool,
    next_id: u64,
    turn: u64,
    helper: Option<(Demand, Work)>,
    waiting: VecDeque<Entry>,
}

struct Entry {
    id: u64,
    turn: u64,
    demand: Demand,
    work: Work,
}

struct Pending<'a> {
    queue: &'a Queue,
    id: u64,
}

impl RenderExecutor {
    pub(in crate::bot) fn for_host() -> Self {
        Self::new(thread::available_parallelism().map_or(1, std::num::NonZeroUsize::get))
    }

    pub(in crate::bot::render) fn new(cpus: usize) -> Self {
        Self(Arc::new(Pool {
            queue: Arc::new(Queue {
                state: Mutex::default(),
                ready: Condvar::new(),
                capacity: cpus.clamp(1, MAX_CONCURRENT_RENDERS),
            }),
            admission: std::array::from_fn(|_| Semaphore::new(PER_PRIORITY)),
        }))
    }

    #[cfg(test)]
    pub(in crate::bot::render) fn queued(&self) -> Vec<super::Priority> {
        self.0
            .queue
            .lock()
            .waiting
            .iter()
            .map(|item| item.demand.current())
            .collect()
    }

    pub(in crate::bot::render) fn page_dispatch(&self) -> impl Fn(PageTask) + use<> {
        let queue = Arc::clone(&self.0.queue);
        move |task| {
            queue.help(Box::new(move |pool, owner| {
                task.run_while(|| pool.lock().can_continue(owner));
            }));
        }
    }

    async fn admit(&self, demand: &Demand) -> Result<SemaphorePermit<'_>, Offloaded> {
        let mut changes = demand.0.subscribe();
        loop {
            let index = *changes.borrow_and_update() as usize;
            tokio::select! {
                permit = self.0.admission[index].acquire() => {
                    return permit.map_err(|_| Offloaded::Cancelled);
                }
                updated = changes.changed() => updated.map_err(|_| Offloaded::Cancelled)?,
            }
        }
    }

    pub(in crate::bot::render) async fn run<T: Send + 'static>(
        &self,
        name: &'static str,
        demand: &Demand,
        work: impl FnOnce() -> T + Send + 'static,
    ) -> Result<T, Offloaded> {
        let submitted = Instant::now();
        let _admitted = self.admit(demand).await?;
        let (tx, rx) = oneshot::channel();
        let task: Work = Box::new(move |_, priority| {
            if tx.is_closed() {
                return;
            }
            let started = Instant::now();
            let result = panicguard::guard_sync(name, work).map_err(Offloaded::Panicked);
            tracing::debug!(
                job = name,
                priority = ?priority.current(),
                queue_ms = started.duration_since(submitted).as_secs_f64() * 1000.0,
                render_ms = started.elapsed().as_secs_f64() * 1000.0,
                "render executor completed job"
            );
            let _ = tx.send(result);
        });
        let _pending = self.0.queue.submit(demand.clone(), task)?;
        rx.await.map_err(|_| Offloaded::Cancelled)?
    }
}

impl Drop for Pool {
    fn drop(&mut self) {
        self.queue.lock().closed = true;
        self.queue.ready.notify_all();
    }
}

impl Drop for Pending<'_> {
    fn drop(&mut self) {
        let mut state = self.queue.lock();
        if let Some(i) = state.waiting.iter().position(|e| e.id == self.id) {
            let removed = state.waiting.remove(i);
            drop(state);
            drop(removed);
        }
    }
}

impl Queue {
    fn lock(&self) -> MutexGuard<'_, State> {
        self.state.lock().unwrap_or_else(PoisonError::into_inner)
    }

    fn start(self: &Arc<Self>, state: &mut State) -> Result<(), Offloaded> {
        while state.workers < self.capacity {
            let worker = Arc::clone(self);
            let index = state.workers;
            let thread = thread::Builder::new().name(format!("holo-render-{index}"));
            if let Err(error) = thread.spawn(move || worker.serve(index)) {
                tracing::error!(%error, workers = state.workers, "render thread failed to start");
                break;
            }
            state.workers += 1;
        }
        if state.workers == 0 {
            Err(Offloaded::Cancelled)
        } else {
            Ok(())
        }
    }

    fn submit(self: &Arc<Self>, demand: Demand, work: Work) -> Result<Pending<'_>, Offloaded> {
        let mut state = self.lock();
        self.start(&mut state)?;
        let id = state.next_id;
        let turn = state.turn;
        state.next_id = id.wrapping_add(1);
        state.waiting.push_back(Entry {
            id,
            turn,
            demand,
            work,
        });
        drop(state);
        self.ready.notify_one();
        Ok(Pending { queue: self, id })
    }

    fn help(&self, work: Work) {
        let mut state = self.lock();
        let Some(owner) = state.lend_worker() else {
            return;
        };
        state.helper = Some((owner, work));
        drop(state);
        self.ready.notify_one();
    }

    fn serve(&self, index: usize) {
        let mut state = self.lock();
        loop {
            if let Some((owner, work)) = state.take() {
                state.active[index] = Some(owner.clone());
                drop(state);
                work(self, &owner);
                state = self.lock();
                state.active[index] = None;
            } else if state.closed {
                return;
            } else {
                state = self
                    .ready
                    .wait(state)
                    .unwrap_or_else(PoisonError::into_inner);
            }
        }
    }
}

impl State {
    fn lend_worker(&self) -> Option<Demand> {
        if self.closed || self.helper.is_some() || !self.waiting.is_empty() {
            return None;
        }
        let active = &self.active[..self.workers];
        if active.iter().all(Option::is_some) {
            return None;
        }
        active.iter().flatten().next().cloned()
    }

    fn can_continue(&self, owner: &Demand) -> bool {
        let priority = owner.current();
        !self.closed
            && self
                .waiting
                .iter()
                .all(|entry| entry.demand.current() <= priority)
    }

    fn take(&mut self) -> Option<(Demand, Work)> {
        if let Some(work) = self.helper.take() {
            return Some(work);
        }
        let (index, _) = self.waiting.iter().enumerate().min_by_key(|(_, entry)| {
            let age = self.turn.saturating_sub(entry.turn) / PROMOTION_INTERVAL;
            Reverse((entry.demand.current() as u64 + age).min(2))
        })?;
        self.turn = self.turn.saturating_add(1);
        self.waiting
            .remove(index)
            .map(|entry| (entry.demand, entry.work))
    }
}

#[cfg(test)]
mod tests;
