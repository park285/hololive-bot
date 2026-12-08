use std::io::{self, Write};
use std::sync::{Arc, Mutex, MutexGuard, PoisonError};

use tracing::subscriber::with_default;

use super::{Offloaded, catch, guard, guard_sync, offload};
use crate::settings::{LogLevel, LoggingSettings};
use logging::Builder;

static CALLSITE: Mutex<()> = Mutex::new(());

fn serial() -> MutexGuard<'static, ()> {
    CALLSITE.lock().unwrap_or_else(PoisonError::into_inner)
}

#[derive(Clone, Default)]
struct Sink(Arc<Mutex<Vec<u8>>>);

impl Sink {
    fn text(&self) -> String {
        String::from_utf8(
            self.0
                .lock()
                .unwrap_or_else(PoisonError::into_inner)
                .clone(),
        )
        .expect("utf-8 log")
    }
}

impl Write for Sink {
    fn write(&mut self, bytes: &[u8]) -> io::Result<usize> {
        self.0
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .extend_from_slice(bytes);
        Ok(bytes.len())
    }

    fn flush(&mut self) -> io::Result<()> {
        Ok(())
    }
}

fn console() -> LoggingSettings {
    LoggingSettings {
        level: LogLevel::Info,
        dir: String::new(),
        max_size_mb: 5,
        max_backups: 5,
        max_age_days: 30,
        compress: true,
    }
}

#[test]
fn recovered_panics_are_logged_with_guard_panic_and_stack_fields() {
    let _serial = serial();
    let sink = Sink::default();
    let (subscriber, _guard) = Builder::new(&console().config("bot.log"))
        .stdout(sink.clone())
        .build()
        .expect("console logger");
    let outcome = with_default(subscriber, || {
        guard_sync("collector-job", || panic!("boom"))
    });
    let error = outcome.expect_err("panic recovered");
    assert_eq!(
        error.to_string(),
        "panicguard: collector-job: recovered panic: boom"
    );
    let line = sink.text();
    assert!(
        line.contains("\"msg\":\"background task panic recovered\""),
        "{line}"
    );
    assert!(line.contains("\"guard\":\"collector-job\""), "{line}");
    assert!(line.contains("\"panic\":\"boom\""), "{line}");
    assert!(line.contains("\"stack\":\""), "{line}");
}

#[test]
fn values_pass_through_and_formatted_panics_keep_their_text() {
    let _serial = serial();
    assert_eq!(guard_sync("plain", || 7), Ok(7));
    let error = guard_sync("formatted", || panic!("bad {}", 42)).expect_err("panic");
    assert_eq!(error.panic(), "bad 42");
}

#[test]
fn futures_are_guarded_across_await_points() {
    let _serial = serial();
    let runtime = tokio::runtime::Builder::new_current_thread()
        .build()
        .expect("runtime");
    let ok = runtime.block_on(guard("async-ok", async {
        tokio::task::yield_now().await;
        3
    }));
    assert_eq!(ok, Ok(3));
    let error = runtime
        .block_on(guard("async-panic", async {
            tokio::task::yield_now().await;
            panic!("late");
        }))
        .expect_err("panic");
    assert_eq!(
        error.to_string(),
        "panicguard: async-panic: recovered panic: late"
    );
}

#[test]
fn blocking_work_returns_its_value_and_reports_its_panic_to_the_caller() {
    let _serial = serial();
    let runtime = tokio::runtime::Builder::new_current_thread()
        .build()
        .expect("runtime");
    runtime.block_on(async {
        assert_eq!(offload("blocking", || 5).await, Ok(5));
        let outcome = catch(offload("blocking", || -> u8 { panic!("blocking boom") }))
            .await
            .expect("the awaiting task does not panic");
        let Err(Offloaded::Panicked(recovered)) = outcome else {
            panic!("blocking panic must be returned: {outcome:?}");
        };
        assert_eq!(recovered.panic(), "blocking boom");
    });
}
