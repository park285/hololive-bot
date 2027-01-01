use std::collections::HashMap;
use std::sync::{Mutex, MutexGuard, PoisonError};
use std::time::SystemTime;

use hololive_alarm_core::ledger::{self, Notification};
use time::OffsetDateTime;

use crate::error::{Error, ledger_error};

#[derive(Clone, Debug)]
struct Batch {
    id: u64,
    evaluated_at: OffsetDateTime,
    notifications: Vec<Notification>,
}

#[derive(Debug, Default)]
pub struct Unstaged(Mutex<Pending>);

#[derive(Debug, Default)]
struct Pending {
    next: u64,
    batches: HashMap<String, Batch>,
}

impl Unstaged {
    fn lock(&self) -> MutexGuard<'_, Pending> {
        self.0.lock().unwrap_or_else(PoisonError::into_inner)
    }

    fn forget(&self, channel: &str, id: u64) {
        let mut unstaged = self.lock();
        if unstaged
            .batches
            .get(channel)
            .is_some_and(|batch| batch.id == id)
        {
            unstaged.batches.remove(channel);
        }
    }

    pub async fn stage(
        &self,
        ledger: &ledger::Store,
        channel: &str,
        now: OffsetDateTime,
        notifications: &[Notification],
    ) -> Result<(), Error> {
        let id = {
            let mut unstaged = self.lock();
            unstaged.next += 1;
            let id = unstaged.next;
            let batch = Batch {
                id,
                evaluated_at: now,
                notifications: notifications.to_vec(),
            };
            unstaged.batches.insert(channel.to_owned(), batch);
            id
        };
        let staged = ledger
            .stage_candidates(channel, SystemTime::from(now), notifications)
            .await;
        if matches!(staged, Ok(()) | Err(ledger::Error::Invalid(_))) {
            self.forget(channel, id);
        }
        staged.map_err(ledger_error(
            "stage selected candidates: stage upcoming channel",
        ))
    }

    pub async fn flush(&self, ledger: &ledger::Store) -> Result<(), Error> {
        let batches: Vec<(String, Batch)> = self
            .lock()
            .batches
            .iter()
            .map(|(channel, batch)| (channel.clone(), batch.clone()))
            .collect();
        for (channel, batch) in batches {
            ledger
                .stage_candidates(
                    &channel,
                    SystemTime::from(batch.evaluated_at),
                    &batch.notifications,
                )
                .await
                .map_err(ledger_error(
                    "flush unstaged upcoming: flush upcoming channel",
                ))?;
            self.forget(&channel, batch.id);
        }
        Ok(())
    }
}
