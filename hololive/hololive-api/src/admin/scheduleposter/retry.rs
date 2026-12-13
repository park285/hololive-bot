use std::collections::hash_map::RandomState;
use std::future::Future;
use std::hash::BuildHasher;
use std::time::Duration;

use tokio::time::Instant;

#[cfg(test)]
mod tests;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) struct Policy {
    pub max_attempts: u32,
    pub base: Duration,
    pub max: Duration,
    pub jitter: Duration,
}

pub(super) const TRANSLATION: Policy = Policy {
    max_attempts: 10,
    base: Duration::from_secs(5),
    max: Duration::from_mins(1),
    jitter: Duration::from_secs(2),
};

pub(super) const X_TIMELINE: Policy = Policy {
    max_attempts: 3,
    base: Duration::from_secs(1),
    max: Duration::from_secs(4),
    jitter: Duration::from_secs(2),
};

#[derive(Debug, PartialEq, Eq)]
pub(super) enum Failure<E> {
    Aborted(E),
    Exhausted(E),
    Expired(E),
}

impl<E> Failure<E> {
    pub(super) const fn error(&self) -> &E {
        match self {
            Self::Aborted(error) | Self::Exhausted(error) | Self::Expired(error) => error,
        }
    }

    pub(super) fn into_error(self) -> E {
        match self {
            Self::Aborted(error) | Self::Exhausted(error) | Self::Expired(error) => error,
        }
    }
}

impl Policy {
    fn delay(&self, attempt: u32) -> Duration {
        let mut delay = self.base;
        for _ in 0..attempt {
            delay = delay.saturating_mul(2);
        }
        let jitter = u64::try_from(self.jitter.min(delay).as_nanos()).unwrap_or(u64::MAX);
        if jitter > 0 {
            let random = RandomState::new().hash_one(attempt) % jitter;
            delay = delay.saturating_add(Duration::from_nanos(random));
        }
        delay.min(self.max)
    }
}

pub(super) struct Hooks<S, R> {
    pub should_retry: S,
    pub on_retry: R,
}

pub(super) async fn retry<T, E, F, Fut, S, R>(
    policy: &Policy,
    deadline: Option<Instant>,
    mut hooks: Hooks<S, R>,
    mut attempt: F,
) -> Result<T, Failure<E>>
where
    F: FnMut() -> Fut,
    Fut: Future<Output = Result<T, E>> + Send,
    S: FnMut(&E) -> bool,
    R: FnMut(u32, &E),
{
    let mut number = 0;
    loop {
        let error = match attempt().await {
            Ok(value) => return Ok(value),
            Err(error) => error,
        };
        if !(hooks.should_retry)(&error) {
            return Err(Failure::Aborted(error));
        }
        if number + 1 >= policy.max_attempts.max(1) {
            return Err(Failure::Exhausted(error));
        }
        let wake = Instant::now() + policy.delay(number);
        (hooks.on_retry)(number + 1, &error);
        if let Some(deadline) = deadline.filter(|&deadline| deadline <= wake) {
            tokio::time::sleep_until(deadline).await;
            return Err(Failure::Expired(error));
        }
        tokio::time::sleep_until(wake).await;
        number += 1;
    }
}
