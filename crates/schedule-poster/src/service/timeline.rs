use std::collections::HashSet;
use std::mem::DropGuard;
use std::sync::{Arc, Mutex, MutexGuard, PoisonError};

use tokio::sync::oneshot;
use tokio::time::{Instant, sleep_until, timeout_at};

use super::{PageEnd, Shared, Target};
use crate::metrics::{TimelineEvent, TimelineTask, XPage};
use crate::retry::X_TIMELINE;
use crate::source::{REQUEST_TIMEOUT, SourceError, StatusPage};

const MAX_TIMELINE_RETRIES_PER_ACCOUNT: u32 = 5;
type Page = Result<Arc<StatusPage>, Arc<SourceError>>;

struct Flight {
    account: String,
    cursor: Arc<str>,
    waiters: Vec<oneshot::Sender<Page>>,
}

#[derive(Default)]
pub struct Flights(Mutex<Vec<Flight>>);

impl Flights {
    fn active(&self) -> MutexGuard<'_, Vec<Flight>> {
        self.0.lock().unwrap_or_else(PoisonError::into_inner)
    }

    fn join_or_start(&self, account: &str, cursor: &Arc<str>) -> Option<oneshot::Receiver<Page>> {
        let mut active = self.active();
        if let Some(flight) = active
            .iter_mut()
            .find(|f| f.account == account && &f.cursor == cursor)
        {
            let (send, receive) = oneshot::channel();
            flight.waiters.push(send);
            return Some(receive);
        }
        active.push(Flight {
            account: account.to_owned(),
            cursor: Arc::clone(cursor),
            waiters: Vec::new(),
        });
        None
    }

    fn remove(&self, account: &str, cursor: &Arc<str>) -> Flight {
        let mut active = self.active();
        let index = active
            .iter()
            .position(|f| f.account == account && &f.cursor == cursor)
            .expect("only the owner removes its timeline request");
        active.swap_remove(index)
    }
}

fn expired() -> Arc<SourceError> {
    Arc::new(SourceError::Incomplete("page deadline elapsed"))
}

pub(super) async fn before_deadline<T>(
    deadline: Instant,
    operation: impl Future<Output = T>,
) -> Result<T, Arc<SourceError>> {
    match timeout_at(deadline, operation).await {
        Ok(value) if Instant::now() < deadline => Ok(value),
        _ => Err(expired()),
    }
}

impl Shared {
    pub(crate) async fn collect_pages(
        &self,
        task: TimelineTask,
        target: &Target,
        max_pages: usize,
        mut take: impl FnMut(&StatusPage) -> bool,
    ) -> PageEnd {
        let mut cursor = Arc::<str>::default();
        let mut cursors = HashSet::new();
        let mut retries_left = MAX_TIMELINE_RETRIES_PER_ACCOUNT;
        let mut pages = 0;
        let end = loop {
            if pages == max_pages {
                break PageEnd::MaxPages;
            }
            let deadline = Instant::now() + REQUEST_TIMEOUT;
            let page = match self
                .timeline_page(
                    task,
                    target,
                    &cursor,
                    pages + 1,
                    deadline,
                    &mut retries_left,
                )
                .await
            {
                Ok(page) => page,
                Err(error) => break PageEnd::SourceError(error),
            };
            pages += 1;
            if page.results.is_empty() || take(&page) || page.cursor.bottom.is_empty() {
                break PageEnd::Completed;
            }
            cursor = Arc::from(page.cursor.bottom.as_str());
            if !cursors.insert(Arc::clone(&cursor)) {
                break PageEnd::CursorLoop;
            }
        };
        self.metrics.scan(task, end.result());
        if pages > 0 && !matches!(end, PageEnd::Completed) {
            self.metrics.timeline_event(task, TimelineEvent::Partial);
        }
        end
    }

    pub(super) async fn timeline_page(
        &self,
        task: TimelineTask,
        target: &Target,
        cursor: &Arc<str>,
        number: usize,
        deadline: Instant,
        retries_left: &mut u32,
    ) -> Page {
        if Instant::now() >= deadline {
            return Err(expired());
        }
        let account = &target.x_user_id;
        if let Some(waiter) = self.flights.join_or_start(account, cursor) {
            self.metrics.timeline_event(task, TimelineEvent::Joined);
            return before_deadline(deadline, waiter)
                .await?
                .map_err(|_| Arc::new(SourceError::Incomplete("page owner cancelled")))?;
        }
        let owner = DropGuard::new((), |()| {
            self.flights.remove(account, cursor);
            self.metrics.timeline_event(task, TimelineEvent::Cancelled);
        });
        let page = if Instant::now() >= deadline {
            Err(expired())
        } else {
            let page = self
                .fetch_page(task, target, cursor, number, deadline, retries_left)
                .await;
            self.metrics.page_episode(&target.channel_id, page.is_ok());
            page
        };
        DropGuard::dismiss(owner);
        for waiter in self.flights.remove(account, cursor).waiters {
            let _ = waiter.send(page.clone());
        }
        page
    }

    async fn fetch_page(
        &self,
        task: TimelineTask,
        target: &Target,
        cursor: &str,
        number: usize,
        deadline: Instant,
        retries_left: &mut u32,
    ) -> Page {
        let mut page_retries = 0;
        loop {
            if page_retries > 0 {
                if Instant::now() >= deadline {
                    self.metrics
                        .timeline_event(task, TimelineEvent::DeadlineSkipped);
                    return Err(expired());
                }
                *retries_left -= 1;
                self.metrics.timeline_event(task, TimelineEvent::Retried);
            }
            let request = self.sources.statuses(&target.x_user_id, cursor);
            let attempt = DropGuard::new((), |()| {
                self.metrics
                    .attempt(task, &target.channel_id, XPage::Cancelled);
            });
            let result = before_deadline(deadline, request).await;
            DropGuard::dismiss(attempt);
            let outcome = if matches!(result, Ok(Ok(_))) {
                XPage::Succeeded
            } else {
                XPage::Failed
            };
            self.metrics.attempt(task, &target.channel_id, outcome);
            let error = match result? {
                Ok(page) => {
                    self.record_recovery(task, &target.channel_id, number, page_retries);
                    return Ok(Arc::new(page));
                }
                Err(error) => error,
            };
            if !error.retryable || *retries_left == 0 || page_retries + 1 >= X_TIMELINE.max_attempts
            {
                return Err(Arc::new(error.source));
            }
            let wake = Instant::now() + X_TIMELINE.delay(page_retries);
            page_retries += 1;
            self.metrics.timeline_event(task, TimelineEvent::Eligible);
            tracing::warn!(
                task = task.label(),
                channel_id = target.channel_id,
                page = number,
                attempt = page_retries,
                status = 500,
                "Schedule poster timeline page eligible for retry"
            );
            if wake >= deadline {
                self.metrics
                    .timeline_event(task, TimelineEvent::DeadlineSkipped);
                sleep_until(deadline).await;
                return Err(Arc::new(error.source));
            }
            sleep_until(wake).await;
        }
    }

    fn record_recovery(
        &self,
        task: TimelineTask,
        channel_id: &str,
        page: usize,
        page_retries: u32,
    ) {
        if page_retries > 0 {
            self.metrics.timeline_event(task, TimelineEvent::Recovered);
            tracing::info!(
                task = task.label(),
                channel_id,
                page,
                page_retries,
                "Schedule poster timeline page recovered after retry"
            );
        }
    }
}
