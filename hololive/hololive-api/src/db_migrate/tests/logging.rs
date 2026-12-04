use std::io::{self, Write};
use std::sync::{Arc, Mutex, PoisonError};

use crate::db_migrate::TextLog;

#[derive(Clone, Default)]
struct Captured(Arc<Mutex<Vec<u8>>>);

impl Write for Captured {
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

fn logged(emit: impl FnOnce()) -> String {
    let captured = Captured::default();
    tracing::subscriber::with_default(TextLog::new(captured.clone()), emit);
    let bytes = captured
        .0
        .lock()
        .unwrap_or_else(PoisonError::into_inner)
        .clone();
    String::from_utf8(bytes).expect("utf-8")
}

#[test]
fn events_render_like_the_go_slog_default_handler() {
    let line = logged(|| {
        tracing::info!(
            mode = "uds",
            host = %"/var/run/postgresql",
            port = 5432_u16,
            database = %"hololive",
            "postgres_pool_connected"
        );
    });
    assert_eq!(
        line,
        "INFO postgres_pool_connected mode=uds host=/var/run/postgresql port=5432 database=hololive\n"
    );
}

#[test]
fn values_slog_would_quote_are_quoted_and_debug_events_are_dropped() {
    let line = logged(|| {
        tracing::debug!(error = "hidden", "postgres connection closed with an error");
        tracing::warn!(reason = "two words", empty = "", "attention");
    });
    assert_eq!(line, "WARN attention reason=\"two words\" empty=\"\"\n");
}
