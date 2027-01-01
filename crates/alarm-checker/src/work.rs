use std::future::Future;
use std::sync::Arc;

use tokio::sync::Semaphore;
use tokio::task::JoinSet;

pub fn unique<'a>(values: impl IntoIterator<Item = &'a str>) -> impl Iterator<Item = &'a str> {
    let mut seen = std::collections::HashSet::new();
    values
        .into_iter()
        .filter(move |&value| !value.is_empty() && seen.insert(value))
}

pub async fn concurrently<I, O, F, Fut>(limit: usize, inputs: Vec<I>, work: F) -> Vec<O>
where
    O: Send + 'static,
    F: Fn(I) -> Fut,
    Fut: Future<Output = O> + Send + 'static,
{
    let permits = Arc::new(Semaphore::new(limit.max(1)));
    let mut tasks = JoinSet::new();
    let mut slots: Vec<Option<O>> = Vec::with_capacity(inputs.len());
    for (index, input) in inputs.into_iter().enumerate() {
        slots.push(None);
        let permits = Arc::clone(&permits);
        let task = work(input);
        tasks.spawn(async move {
            let _permit = permits.acquire_owned().await;
            (index, task.await)
        });
    }
    while let Some(joined) = tasks.join_next().await {
        let (index, outcome) =
            joined.unwrap_or_else(|error| std::panic::resume_unwind(error.into_panic()));
        slots[index] = Some(outcome);
    }
    slots.into_iter().flatten().collect()
}
