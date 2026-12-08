#[cfg(test)]
mod tests;

use std::any::Any;
use std::backtrace::Backtrace;
use std::cell::{Cell, RefCell};
use std::future::{Future, poll_fn};
use std::panic::{self, AssertUnwindSafe};
use std::pin::pin;
use std::sync::Once;
use std::task::Poll;

use thiserror::Error;

pub const BACKGROUND_TASK_MESSAGE: &str = "background goroutine panic recovered";

type Payload = Box<dyn Any + Send>;

thread_local! {
    static GUARDED: Cell<usize> = const { Cell::new(0) };
    static STACK: RefCell<Option<String>> = const { RefCell::new(None) };
}

static HOOK: Once = Once::new();

#[derive(Clone, Debug, PartialEq, Eq, Error)]
#[error("panicguard: {name}: recovered panic: {panic}")]
pub struct Recovered {
    name: String,
    panic: String,
}

impl Recovered {
    pub fn panic(&self) -> &str {
        &self.panic
    }
}

#[derive(Clone, Debug, PartialEq, Eq, Error)]
pub enum Offloaded {
    #[error(transparent)]
    Panicked(Recovered),
    #[error("panicguard: blocking task cancelled before it ran")]
    Cancelled,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Caught {
    pub message: String,
    pub kind: &'static str,
    pub stack: String,
}

pub async fn catch<F: Future>(future: F) -> Result<F::Output, Caught> {
    install_hook();
    let mut future = pin!(future);
    let outcome = poll_fn(|context| {
        match guarded(|| panic::catch_unwind(AssertUnwindSafe(|| future.as_mut().poll(context)))) {
            Ok(Poll::Pending) => Poll::Pending,
            Ok(Poll::Ready(value)) => Poll::Ready(Ok(value)),
            Err(payload) => Poll::Ready(Err(payload)),
        }
    })
    .await;
    outcome.map_err(|payload: Payload| caught(payload.as_ref()))
}

pub fn guard_sync<T>(name: &str, body: impl FnOnce() -> T) -> Result<T, Recovered> {
    install_hook();
    guarded(|| panic::catch_unwind(AssertUnwindSafe(body)))
        .map_err(|payload| report(name, caught(payload.as_ref())))
}

pub async fn guard<F: Future>(name: &str, future: F) -> Result<F::Output, Recovered> {
    catch(future).await.map_err(|caught| report(name, caught))
}

pub async fn offload<T: Send + 'static>(
    name: &str,
    work: impl FnOnce() -> T + Send + 'static,
) -> Result<T, Offloaded> {
    install_hook();
    tokio::task::spawn_blocking(move || {
        guarded(|| panic::catch_unwind(AssertUnwindSafe(work)))
            .map_err(|payload| caught(payload.as_ref()))
    })
    .await
    .map_err(|_| Offloaded::Cancelled)?
    .map_err(|caught| Offloaded::Panicked(report(name, caught)))
}

fn install_hook() {
    HOOK.call_once(|| {
        let previous = panic::take_hook();
        panic::set_hook(Box::new(move |info| {
            if GUARDED.with(Cell::get) == 0 {
                previous(info);
                return;
            }
            let stack = Backtrace::force_capture().to_string();
            STACK.with(|slot| *slot.borrow_mut() = Some(stack));
        }));
    });
}

fn guarded<R>(body: impl FnOnce() -> R) -> R {
    GUARDED.with(|depth| depth.set(depth.get() + 1));
    let result = body();
    GUARDED.with(|depth| depth.set(depth.get() - 1));
    result
}

fn caught(payload: &(dyn Any + Send)) -> Caught {
    let text = payload
        .downcast_ref::<&str>()
        .map(|text| (*text).to_owned())
        .or_else(|| payload.downcast_ref::<String>().cloned());
    let stack = STACK
        .with(|slot| slot.borrow_mut().take())
        .unwrap_or_default();
    Caught {
        kind: if text.is_some() { "string" } else { "unknown" },
        message: text.unwrap_or_else(|| "Box<dyn Any>".to_owned()),
        stack,
    }
}

fn report(name: &str, caught: Caught) -> Recovered {
    tracing::error!(
        guard = name,
        panic = caught.message.as_str(),
        stack = caught.stack.as_str(),
        "{BACKGROUND_TASK_MESSAGE}"
    );
    Recovered {
        name: name.to_owned(),
        panic: caught.message,
    }
}
