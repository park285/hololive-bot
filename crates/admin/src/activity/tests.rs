use std::collections::BTreeMap;
use std::fmt;
use std::sync::{Arc, Mutex, PoisonError};

use tracing::field::{Field, Visit};
use tracing::span::{Attributes, Id, Record};
use tracing::{Event, Level, Metadata, Subscriber};

type Fields = BTreeMap<String, String>;
type Events = Vec<(Level, Fields)>;

#[derive(Clone, Default)]
struct Capture(Arc<Mutex<Events>>);

impl Capture {
    fn events(&self) -> Events {
        self.0
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .clone()
    }
}

struct Collect<'a>(&'a mut Fields);

impl Visit for Collect<'_> {
    fn record_str(&mut self, field: &Field, value: &str) {
        self.0.insert(field.name().to_owned(), value.to_owned());
    }

    fn record_i64(&mut self, field: &Field, value: i64) {
        self.0
            .insert(field.name().to_owned(), format!("int:{value}"));
    }

    fn record_u64(&mut self, field: &Field, value: u64) {
        self.0
            .insert(field.name().to_owned(), format!("int:{value}"));
    }

    fn record_bool(&mut self, field: &Field, value: bool) {
        self.0
            .insert(field.name().to_owned(), format!("bool:{value}"));
    }

    fn record_debug(&mut self, field: &Field, value: &dyn fmt::Debug) {
        self.0.insert(field.name().to_owned(), format!("{value:?}"));
    }
}

impl Subscriber for Capture {
    fn enabled(&self, _: &Metadata<'_>) -> bool {
        true
    }

    fn new_span(&self, _: &Attributes<'_>) -> Id {
        Id::from_u64(1)
    }

    fn record(&self, _: &Id, _: &Record<'_>) {}

    fn record_follows_from(&self, _: &Id, _: &Id) {}

    fn event(&self, event: &Event<'_>) {
        let mut fields = Fields::new();
        event.record(&mut Collect(&mut fields));
        self.0
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .push((*event.metadata().level(), fields));
    }

    fn enter(&self, _: &Id) {}

    fn exit(&self, _: &Id) {}
}

fn captured(emit: impl FnOnce()) -> Events {
    let capture = Capture::default();
    tracing::subscriber::with_default(capture.clone(), emit);
    capture.events()
}

fn fields(pairs: &[(&str, &str)]) -> Fields {
    pairs
        .iter()
        .map(|(key, value)| ((*key).to_owned(), (*value).to_owned()))
        .collect()
}

#[test]
fn activity_is_an_info_record_with_type_summary_and_detail_group() {
    let events = captured(|| {
        crate::activity!(
            "settings_update",
            "Settings updated",
            alarm_advance_minutes = 5,
            room_name = "synthetic-room",
        );
    });
    assert_eq!(
        events,
        vec![(
            Level::INFO,
            fields(&[
                ("message", "activity"),
                ("type", "settings_update"),
                ("summary", "Settings updated"),
                ("details.alarm_advance_minutes", "int:5"),
                ("details.room_name", "synthetic-room"),
            ])
        )]
    );
}

#[test]
fn activity_without_details_carries_only_type_and_summary() {
    let events = captured(|| crate::activity!("room_add", "Room added"));
    assert_eq!(
        events,
        vec![(
            Level::INFO,
            fields(&[
                ("message", "activity"),
                ("type", "room_add"),
                ("summary", "Room added"),
            ])
        )]
    );
}
