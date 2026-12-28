use std::collections::HashSet;
use std::mem::DropGuard;
use std::sync::{Arc, Mutex, MutexGuard, PoisonError};

use tokio::time::{Instant, sleep_until, timeout_at};

use self::pacing::Pacing;
use self::pages::{Pages, Request};
use super::{PageEnd, Shared, Target};
use crate::metrics::{TimelineEvent, TimelineTask, XPage};
use crate::retry::X_TIMELINE;
use crate::source::{PAGE_DEADLINE, REQUEST_TIMEOUT, SourceError, StatusPage};

mod pacing;
mod pages;

const MAX_TIMELINE_RETRIES_PER_ACCOUNT: u32 = 5;
type Page = Result<Arc<StatusPage>, Arc<SourceError>>;

#[derive(Default)]
pub struct Flights {
    pages: Mutex<Pages>,
    pacing: Pacing,
}

impl Flights {
    fn pages(&self) -> MutexGuard<'_, Pages> {
        self.pages.lock().unwrap_or_else(PoisonError::into_inner)
    }
}

fn expired() -> Arc<SourceError> {
    Arc::new(SourceError::Incomplete(PAGE_DEADLINE))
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
        let route = task.route();
        let account = &target.x_user_id;
        let request = self.flights.pages().request(route, account, cursor);
        match request {
            Request::Cached(page) => {
                if Instant::now() >= deadline {
                    return Err(expired());
                }
                self.metrics.timeline_event(task, TimelineEvent::Cached);
                return Ok(page);
            }
            Request::Joined(waiter) => {
                self.metrics.timeline_event(task, TimelineEvent::Joined);
                return before_deadline(deadline, waiter)
                    .await?
                    .map_err(|_| Arc::new(SourceError::Incomplete("page owner cancelled")))?;
            }
            Request::Start => {}
        }
        let owner = DropGuard::new((), |()| {
            self.flights.pages().finish(route, account, cursor, None);
            self.metrics.timeline_event(task, TimelineEvent::Cancelled);
        });
        let page = match self.wait_for_turn(task, deadline).await {
            Ok(()) => {
                let page = self
                    .fetch_page(task, target, cursor, number, deadline, retries_left)
                    .await;
                self.metrics
                    .page_episode(route, &target.channel_id, page.is_ok());
                page
            }
            Err(error) => Err(error),
        };
        DropGuard::dismiss(owner);
        let waiters = self
            .flights
            .pages()
            .finish(route, account, cursor, page.as_ref().ok());
        for waiter in waiters {
            let _ = waiter.send(page.clone());
        }
        page
    }

    async fn wait_for_turn(
        &self,
        task: TimelineTask,
        deadline: Instant,
    ) -> Result<(), Arc<SourceError>> {
        let turn = self.flights.pacing.wait(&self.metrics, task, deadline);
        before_deadline(deadline, turn).await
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
        let max_attempts = if task == TimelineTask::Recollect && cursor.is_empty() {
            1
        } else {
            X_TIMELINE.max_attempts
        };
        let mut page_retries = 0;
        loop {
            if page_retries > 0 {
                if let Err(error) = self.wait_for_turn(task, deadline).await {
                    self.metrics
                        .timeline_event(task, TimelineEvent::DeadlineSkipped);
                    return Err(error);
                }
                *retries_left -= 1;
                self.metrics.timeline_event(task, TimelineEvent::Retried);
            }
            let request = self
                .sources
                .timeline(task.route(), &target.x_user_id, cursor);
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
            if matches!(
                error,
                SourceError::Status(500) | SourceError::RetryAfter(500)
            ) && self.flights.pacing.failed(&target.x_user_id)
            {
                self.metrics.timeline_event(task, TimelineEvent::Slowdown);
                tracing::warn!(
                    task = task.into_str(),
                    channel_id = target.channel_id,
                    "Schedule poster timeline requests slowed after cross-account HTTP 500s"
                );
            }
            if !error.transient() || *retries_left == 0 || page_retries + 1 >= max_attempts {
                return Err(Arc::new(error));
            }
            let wake = Instant::now() + X_TIMELINE.delay(page_retries);
            page_retries += 1;
            self.metrics.timeline_event(task, TimelineEvent::Eligible);
            tracing::warn!(
                task = task.into_str(),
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
                return Err(Arc::new(error));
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
                task = task.into_str(),
                channel_id,
                page,
                page_retries,
                "Schedule poster timeline page recovered after retry"
            );
        }
    }
}
