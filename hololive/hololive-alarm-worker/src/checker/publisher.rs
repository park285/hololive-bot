use std::sync::Arc;

use tokio::sync::Notify;
use tokio::time::Instant;

use super::metrics::Metrics;
use crate::ledger::{self, Delivery, Publication, PublishCounts, PublishError};

#[derive(Clone, Debug)]
pub struct Publisher {
    ledger: ledger::Store,
    wake: Arc<Notify>,
    metrics: Arc<Metrics>,
    batch: usize,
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
        .extend(chunk.receipts.into_iter().map(|receipt| ledger::Receipt {
            ordinal: receipt.ordinal + offset,
            ..receipt
        }));
}

impl Publisher {
    pub fn new(
        ledger: ledger::Store,
        wake: Arc<Notify>,
        metrics: Arc<Metrics>,
        batch: usize,
    ) -> Self {
        Self {
            ledger,
            wake,
            metrics,
            batch: batch.max(1),
        }
    }

    pub async fn publish(&self, deliveries: &[Delivery]) -> Result<Publication, Box<PublishError>> {
        if deliveries.is_empty() {
            return Ok(Publication::default());
        }
        let started = Instant::now();
        let outcome = self.insert(deliveries).await;
        let published = match &outcome {
            Ok(published) => published,
            Err(error) => &error.published,
        };
        self.metrics.publish(started.elapsed(), &published.counts);
        if outcome
            .as_ref()
            .is_ok_and(|published| published.counts.inserted_deliveries > 0)
        {
            self.wake.notify_one();
            self.metrics.wakeup();
        }
        outcome
    }

    async fn insert(&self, deliveries: &[Delivery]) -> Result<Publication, Box<PublishError>> {
        let mut total = Publication::default();
        for (index, chunk) in deliveries.chunks(self.batch).enumerate() {
            match self.ledger.publish(chunk).await {
                Ok(published) => absorb(&mut total, published, index * self.batch),
                Err(mut error) => {
                    absorb(
                        &mut total,
                        std::mem::take(&mut error.published),
                        index * self.batch,
                    );
                    total.counts.requested_deliveries = deliveries.len();
                    error.published = total;
                    return Err(error);
                }
            }
        }
        Ok(total)
    }
}
