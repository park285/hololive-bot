use std::future::{self, Future};
use std::sync::{Arc, Mutex};

use bytes::Bytes;
use hololive_db::postgres::Error as PgError;
use hololive_model::contracts::alarm::CelebrationKind;
use hololive_render_calendar::RenderError;
use hololive_store::member::{self, CalendarEntry, Member};

use super::{ErrorLog, FakeReply, cmd, error_event, reported_key, test_formatter, test_now};
use crate::command::Calendar;
use crate::handlers::{
    CalendarHandler, CalendarImageRenderer, CelebrationFinder, DispatchContext, FallbackCommand,
    FallbackMetrics, FallbackReason, HandlerError, SendError,
};
use crate::messaging::ErrorKey;
use crate::render::CalendarError;
use crate::render::calendar::CalendarMonth;

type SeenQueries = Arc<Mutex<Vec<(u8, i32)>>>;

struct FakeFinder {
    seen: SeenQueries,
    result: Result<Vec<CalendarEntry>, &'static str>,
}

impl FakeFinder {
    fn ok(entries: Vec<CalendarEntry>) -> Self {
        Self {
            seen: Arc::new(Mutex::new(Vec::new())),
            result: Ok(entries),
        }
    }

    fn err(msg: &'static str) -> Self {
        Self {
            seen: Arc::new(Mutex::new(Vec::new())),
            result: Err(msg),
        }
    }
}

impl CelebrationFinder for FakeFinder {
    fn celebrations_in_month(
        &self,
        month: u8,
        year: i32,
    ) -> impl Future<Output = Result<Vec<CalendarEntry>, member::Error>> + Send {
        self.seen.lock().expect("seen").push((month, year));
        let out = match &self.result {
            Ok(entries) => Ok(entries.clone()),
            Err(_) => Err(member::Error::Query(PgError::PoolClosed)),
        };
        future::ready(out)
    }
}

struct FakeRenderer {
    result: Result<Vec<Bytes>, CalendarError>,
}

impl CalendarImageRenderer for FakeRenderer {
    fn render_calendar(
        &self,
        _month: CalendarMonth,
        _entries: &[CalendarEntry],
    ) -> impl Future<Output = Result<Vec<Bytes>, CalendarError>> + Send {
        future::ready(self.result.clone())
    }
}

fn sample_entry() -> CalendarEntry {
    CalendarEntry {
        kind: CelebrationKind::Birthday,
        member: Member {
            id: 1,
            channel_id: "UCcal".to_owned(),
            name: "Tokino Sora".to_owned(),
            name_ko: "토키노 소라".to_owned(),
            ..Member::default()
        },
        day: 15,
        ordinal: 0,
    }
}

#[tokio::test]
async fn calendar_resolves_month_offsets_and_single_page_content_type() {
    let (_db, formatter) = test_formatter().await;
    let metrics = Arc::new(FallbackMetrics::new());
    let finder = FakeFinder::ok(vec![sample_entry()]);
    let seen = Arc::clone(&finder.seen);
    let renderer = FakeRenderer {
        result: Ok(vec![Bytes::from_static(b"png-one")]),
    };
    let reply = FakeReply::plain();
    let command_ctx = cmd("room-cal-1");
    let ctx = DispatchContext {
        cmd: &command_ctx,
        reply: &reply,
        formatter: &formatter,
        now: test_now(),
    };

    CalendarHandler::new(finder, renderer, metrics)
        .execute(
            &ctx,
            Calendar {
                month: None,
                month_offset: 2,
            },
        )
        .await
        .expect("calendar");

    assert_eq!(*seen.lock().expect("seen"), vec![(1, 2027)]);
    let images = reply.images();
    assert_eq!(images.len(), 1);
    assert_eq!(images[0].content_type.as_deref(), Some("image/png"));
    assert_eq!(reply.messages().len(), 0);
}

#[tokio::test]
async fn calendar_falls_back_on_render_failure_and_logs_the_cause() {
    let (_db, formatter) = test_formatter().await;
    let metrics = Arc::new(FallbackMetrics::new());
    let reply = FakeReply::plain();
    let command_ctx = cmd("room-cal-2");
    let ctx = DispatchContext {
        cmd: &command_ctx,
        reply: &reply,
        formatter: &formatter,
        now: test_now(),
    };
    let undrawn = RenderError::Encode(std::io::Error::other("disk full").into());
    let log = ErrorLog::default();
    let _logging = tracing::subscriber::set_default(log.clone());

    CalendarHandler::new(
        FakeFinder::ok(vec![sample_entry()]),
        FakeRenderer {
            result: Err(CalendarError::Draw(Arc::new(undrawn))),
        },
        Arc::clone(&metrics),
    )
    .execute(&ctx, Calendar::default())
    .await
    .expect("fallback text");

    assert_eq!(reply.messages().len(), 1);
    assert!(reply.messages()[0].contains("토키노 소라"));
    assert_eq!(
        metrics.count(FallbackCommand::Calendar, FallbackReason::RenderFailed),
        1
    );
    assert_eq!(
        log.events(),
        [error_event(
            "calendar image render failed, falling back to text",
            "render calendar album: encode calendar png: disk full",
        )]
    );
}

#[tokio::test]
async fn calendar_query_failure_replies_once_and_logs_the_cause() {
    let (_db, formatter) = test_formatter().await;
    let reply = FakeReply::plain();
    let command_ctx = cmd("room-cal-5");
    let ctx = DispatchContext {
        cmd: &command_ctx,
        reply: &reply,
        formatter: &formatter,
        now: test_now(),
    };
    let log = ErrorLog::default();
    let _logging = tracing::subscriber::set_default(log.clone());

    let failed = CalendarHandler::new(
        FakeFinder::err("db down"),
        FakeRenderer { result: Ok(vec![]) },
        Arc::new(FallbackMetrics::new()),
    )
    .execute(&ctx, Calendar::default())
    .await;

    assert_eq!(reported_key(failed), ErrorKey::CalendarQueryFailed);
    assert_eq!(
        reply.messages(),
        [formatter.resolve_error(ErrorKey::CalendarQueryFailed)]
    );
    assert_eq!(
        log.events(),
        [error_event(
            "calendar query failed",
            "load members: postgres: pool is closed",
        )]
    );
}

#[tokio::test]
async fn calendar_suppresses_text_fallback_on_outcome_unknown() {
    let (_db, formatter) = test_formatter().await;
    let metrics = Arc::new(FallbackMetrics::new());
    let reply = FakeReply::plain();
    reply.fail_next_image(SendError::OutcomeUnknown("uncertain".to_owned()));
    let command_ctx = cmd("room-cal-3");
    let ctx = DispatchContext {
        cmd: &command_ctx,
        reply: &reply,
        formatter: &formatter,
        now: test_now(),
    };

    let err = CalendarHandler::new(
        FakeFinder::ok(vec![sample_entry()]),
        FakeRenderer {
            result: Ok(vec![Bytes::from_static(b"a"), Bytes::from_static(b"b")]),
        },
        Arc::clone(&metrics),
    )
    .execute(
        &ctx,
        Calendar {
            month: Some(5),
            month_offset: 0,
        },
    )
    .await
    .expect_err("outcome unknown");

    assert!(matches!(err, HandlerError::ReplyOutcomeUnknown(_)));
    assert_eq!(reply.messages().len(), 0);
    assert_eq!(
        metrics.count(FallbackCommand::Calendar, FallbackReason::OutcomeUnknown),
        1
    );
}

#[tokio::test]
async fn calendar_falls_back_on_image_send_failure() {
    let (_db, formatter) = test_formatter().await;
    let metrics = Arc::new(FallbackMetrics::new());
    let reply = FakeReply::plain();
    reply.fail_next_image(SendError::Failed("upload failed".to_owned()));
    let command_ctx = cmd("room-cal-4");
    let ctx = DispatchContext {
        cmd: &command_ctx,
        reply: &reply,
        formatter: &formatter,
        now: test_now(),
    };

    CalendarHandler::new(
        FakeFinder::ok(vec![sample_entry()]),
        FakeRenderer {
            result: Ok(vec![Bytes::from_static(b"png-one")]),
        },
        Arc::clone(&metrics),
    )
    .execute(&ctx, Calendar::default())
    .await
    .expect("fallback on send fail");

    assert_eq!(reply.messages().len(), 1);
    assert_eq!(
        metrics.count(FallbackCommand::Calendar, FallbackReason::SendFailed),
        1
    );
}
