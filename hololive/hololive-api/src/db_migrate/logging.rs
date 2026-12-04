use std::fmt::{self, Write as _};
use std::io::Write;
use std::sync::{Mutex, PoisonError};

use tracing::field::{Field, Visit};
use tracing::span::{Attributes, Id, Record};
use tracing::{Event, Level, Metadata, Subscriber};

pub struct TextLog<W> {
    sink: Mutex<W>,
}

impl<W: Write + Send + 'static> TextLog<W> {
    pub const fn new(sink: W) -> Self {
        Self {
            sink: Mutex::new(sink),
        }
    }
}

impl<W: Write + Send + 'static> Subscriber for TextLog<W> {
    fn enabled(&self, metadata: &Metadata<'_>) -> bool {
        *metadata.level() <= Level::INFO
    }

    fn new_span(&self, _: &Attributes<'_>) -> Id {
        Id::from_u64(1)
    }

    fn record(&self, _: &Id, _: &Record<'_>) {}

    fn record_follows_from(&self, _: &Id, _: &Id) {}

    fn event(&self, event: &Event<'_>) {
        let mut line = Line::new(*event.metadata().level());
        event.record(&mut line);
        line.finish();
        let mut sink = self.sink.lock().unwrap_or_else(PoisonError::into_inner);
        if sink.write_all(line.text.as_bytes()).is_err() {
            return;
        }
        sink.flush().ok();
    }

    fn enter(&self, _: &Id) {}

    fn exit(&self, _: &Id) {}
}

struct Line {
    text: String,
    message: String,
    attributes: String,
}

impl Line {
    fn new(level: Level) -> Self {
        Self {
            text: level.as_str().to_owned(),
            message: String::new(),
            attributes: String::new(),
        }
    }

    fn finish(&mut self) {
        self.text.push(' ');
        self.text.push_str(&self.message);
        self.text.push_str(&self.attributes);
        self.text.push('\n');
    }

    fn attribute(&mut self, field: &Field, value: &str) {
        self.attributes.push(' ');
        self.attributes.push_str(field.name());
        self.attributes.push('=');
        if needs_quoting(value) {
            write!(self.attributes, "{value:?}").ok();
        } else {
            self.attributes.push_str(value);
        }
    }
}

impl Visit for Line {
    fn record_str(&mut self, field: &Field, value: &str) {
        if field.name() == "message" {
            self.message.push_str(value);
        } else {
            self.attribute(field, value);
        }
    }

    fn record_debug(&mut self, field: &Field, value: &dyn fmt::Debug) {
        let text = format!("{value:?}");
        self.record_str(field, &text);
    }
}

fn needs_quoting(value: &str) -> bool {
    value.is_empty()
        || value
            .chars()
            .any(|c| c == '=' || c == '"' || c.is_whitespace() || c.is_control())
}
