use std::sync::{Arc, Mutex, MutexGuard, PoisonError};
use std::time::Duration;

use hololive_shared::exposition::{Families, Metric, Observations};
use tokio::sync::Notify;
use tokio::time::Instant;

use super::{Delivery, PUBLISH_CHUNK, Publication, PublishCounts, PublishError, Receipt, Store};

const PUBLISH_DURATION: Metric<'static> = Metric::histogram(
    "alarm_dispatch_publish_batch_duration_seconds",
    "Alarm dispatch publisher batch duration in seconds.",
);
const PUBLISH_REQUESTED: Metric<'static> = Metric::counter(
    "alarm_dispatch_publish_requested_deliveries_total",
    "Requested alarm dispatch deliveries published.",
);
const PUBLISH_PROCESSED: Metric<'static> = Metric::counter(
    "alarm_dispatch_publish_processed_deliveries_total",
    "Alarm dispatch deliveries successfully processed by the active publish mode.",
);
const PUBLISH_INSERTED: Metric<'static> = Metric::counter(
    "alarm_dispatch_publish_inserted_deliveries_total",
    "Inserted alarm dispatch deliveries.",
);
const PUBLISH_DUPLICATE: Metric<'static> = Metric::counter(
    "alarm_dispatch_publish_duplicate_deliveries_total",
    "Duplicate alarm dispatch deliveries skipped.",
);
const PUBLISH_HASH_CONFLICT: Metric<'static> = Metric::counter(
    "alarm_dispatch_publish_hash_conflict_total",
    "Alarm dispatch event hash conflicts observed while publishing.",
);
const WAKEUP_SENT: Metric<'static> = Metric::counter(
    "alarm_dispatch_wakeup_sent_total",
    "Alarm dispatch wakeup tokens sent.",
);
const PAUSED_ROOM: Metric<'static> = Metric::counter(
    "alarm_dispatch_pg_paused_room_total",
    "Total PG dispatch rows recorded as canceled because their Kakao room delivery is paused.",
);
const DEFAULT_BUCKETS: [f64; 11] = [
    0.005, 0.01, 0.025, 0.05, 0.1, 0.25, 0.5, 1.0, 2.5, 5.0, 10.0,
];

#[derive(Debug)]
struct Counters {
    duration: Observations,
    requested: u64,
    processed: u64,
    inserted: u64,
    duplicate: u64,
    hash_conflict: u64,
    paused_room: u64,
    wakeups: u64,
}

impl Default for Counters {
    fn default() -> Self {
        Self {
            duration: Observations::new(&DEFAULT_BUCKETS),
            requested: 0,
            processed: 0,
            inserted: 0,
            duplicate: 0,
            hash_conflict: 0,
            paused_room: 0,
            wakeups: 0,
        }
    }
}

#[derive(Clone, Debug)]
pub struct Publisher {
    store: Store,
    wake: Arc<Notify>,
    counters: Arc<Mutex<Counters>>,
    batch: usize,
    wakeup: bool,
}

fn count(value: usize) -> u64 {
    u64::try_from(value).unwrap_or(u64::MAX)
}

fn absorb(total: &mut Publication, chunk: Publication, offset: usize) {
    let (sum, part) = (&mut total.counts, chunk.counts);
    *sum = PublishCounts {
        requested_events: sum.requested_events + part.requested_events,
        inserted_events: sum.inserted_events + part.inserted_events,
        duplicate_events: sum.duplicate_events + part.duplicate_events,
        hash_conflict_events: sum.hash_conflict_events + part.hash_conflict_events,
        requested_deliveries: sum.requested_deliveries + part.requested_deliveries,
        processed_deliveries: sum.processed_deliveries + part.processed_deliveries,
        inserted_deliveries: sum.inserted_deliveries + part.inserted_deliveries,
        paused_room_deliveries: sum.paused_room_deliveries + part.paused_room_deliveries,
        duplicate_deliveries: sum.duplicate_deliveries + part.duplicate_deliveries,
        terminal_duplicates: sum.terminal_duplicates + part.terminal_duplicates,
    };
    total
        .receipts
        .extend(chunk.receipts.into_iter().map(|receipt| Receipt {
            ordinal: receipt.ordinal + offset,
            ..receipt
        }));
}

impl Publisher {
    pub fn new(store: Store, wake: Arc<Notify>, batch: usize) -> Self {
        Self {
            store,
            wake,
            counters: Arc::default(),
            batch: batch.clamp(1, PUBLISH_CHUNK),
            wakeup: true,
        }
    }

    #[must_use]
    pub const fn wakeup(mut self, enabled: bool) -> Self {
        self.wakeup = enabled;
        self
    }

    pub async fn publish(&self, deliveries: &[Delivery]) -> Result<Publication, Box<PublishError>> {
        self.publish_committed(deliveries, |_| {}).await
    }

    pub async fn publish_committed(
        &self,
        deliveries: &[Delivery],
        mut committed: impl FnMut(&Publication) + Send,
    ) -> Result<Publication, Box<PublishError>> {
        if deliveries.is_empty() {
            return Ok(Publication::default());
        }
        let started = Instant::now();
        let outcome = self.insert(deliveries, &mut committed).await;
        let published = match &outcome {
            Ok(published) => published,
            Err(error) => &error.published,
        };
        self.record(started.elapsed(), &published.counts);
        if self.wakeup
            && outcome
                .as_ref()
                .is_ok_and(|published| published.counts.inserted_deliveries > 0)
        {
            self.wake.notify_one();
            self.lock().wakeups += 1;
        }
        outcome
    }

    pub fn export(&self, families: &mut Families) {
        let counters = self.lock();
        counters.duration.export(families, PUBLISH_DURATION, &[]);
        let totals = [
            (PUBLISH_REQUESTED, counters.requested),
            (PUBLISH_PROCESSED, counters.processed),
            (PUBLISH_INSERTED, counters.inserted),
            (PUBLISH_DUPLICATE, counters.duplicate),
            (PUBLISH_HASH_CONFLICT, counters.hash_conflict),
            (PAUSED_ROOM, counters.paused_room),
            (WAKEUP_SENT, counters.wakeups),
        ];
        for (metric, value) in totals {
            families.add_count(metric, &[], value);
        }
    }

    fn lock(&self) -> MutexGuard<'_, Counters> {
        self.counters.lock().unwrap_or_else(PoisonError::into_inner)
    }

    fn record(&self, elapsed: Duration, counts: &PublishCounts) {
        let mut counters = self.lock();
        counters.duration.observe(elapsed.as_secs_f64());
        counters.requested += count(counts.requested_deliveries);
        counters.processed += count(counts.processed_deliveries);
        counters.inserted += count(counts.inserted_deliveries);
        counters.duplicate += count(counts.duplicate_deliveries);
        counters.hash_conflict += count(counts.hash_conflict_events);
        counters.paused_room += count(counts.paused_room_deliveries);
    }

    async fn insert(
        &self,
        deliveries: &[Delivery],
        committed: &mut (impl FnMut(&Publication) + Send),
    ) -> Result<Publication, Box<PublishError>> {
        let mut total = Publication::default();
        for (index, chunk) in deliveries.chunks(self.batch).enumerate() {
            match self.store.publish(chunk).await {
                Ok(published) => {
                    absorb(&mut total, published, index * self.batch);
                    committed(&total);
                }
                Err(mut error) => {
                    absorb(
                        &mut total,
                        std::mem::take(&mut error.published),
                        index * self.batch,
                    );
                    committed(&total);
                    total.counts.requested_deliveries = deliveries.len();
                    error.published = total;
                    return Err(error);
                }
            }
        }
        Ok(total)
    }
}
