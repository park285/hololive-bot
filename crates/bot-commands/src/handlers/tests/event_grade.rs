use std::future::{self, Future};
use std::sync::{Arc, Mutex};

use hololive_api_shared::alarmhttp;
use hololive_model::contracts::alarm::{
    EventGradeRequest, EventGradeResponse, EventType, GradeRegion, Window,
};
use hololive_shared::rfc3339::Timestamp;
use time::{Duration, OffsetDateTime};

use super::{FakeReply, cmd, test_now};
use crate::command::EventGrade;
use crate::handlers::{DispatchContext, EventGradeHandler, EventGradeRegistrar};

#[derive(Clone, Default)]
struct FakeRegistrar {
    requests: Arc<Mutex<Vec<EventGradeRequest>>>,
    response: Option<Result<EventGradeResponse, bool>>,
}

impl FakeRegistrar {
    fn ok(response: EventGradeResponse) -> Self {
        Self {
            requests: Arc::new(Mutex::new(Vec::new())),
            response: Some(Ok(response)),
        }
    }

    fn failing() -> Self {
        Self {
            requests: Arc::new(Mutex::new(Vec::new())),
            response: Some(Err(true)),
        }
    }
}

impl EventGradeRegistrar for FakeRegistrar {
    fn register(
        &self,
        request: &EventGradeRequest,
    ) -> impl Future<Output = Result<EventGradeResponse, alarmhttp::Error>> + Send {
        self.requests
            .lock()
            .expect("requests")
            .push(request.clone());
        let outcome = match self.response {
            Some(Ok(response)) => Ok(response),
            _ => Err(alarmhttp::Error::GradeUnavailable),
        };
        future::ready(outcome)
    }
}

async fn minimal_formatter(db_pool: hololive_db::postgres::Pool) -> crate::formatter::Formatter {
    let strings = hololive_store::messagestrings::MessageStrings::from_entries([]);
    let renderer = hololive_dbtest::messages::renderer(&db_pool).await;
    crate::formatter::Formatter::new("!", renderer, strings, false)
}

#[tokio::test]
async fn event_grade_validates_inputs_and_handles_missing_registrar() {
    let db = hololive_dbtest::TestDatabase::new().await;
    let formatter = minimal_formatter(db.pool().clone()).await;
    let reply = FakeReply::plain();
    let command_ctx = cmd("room-eg-1");
    let ctx = DispatchContext {
        cmd: &command_ctx,
        reply: &reply,
        formatter: &formatter,
        now: test_now(),
    };

    let none_handler: EventGradeHandler<FakeRegistrar> = EventGradeHandler::new(None);
    none_handler.execute(&ctx, None).await.expect("usage");
    none_handler
        .execute(
            &ctx,
            Some(EventGrade {
                score: 0,
                region: GradeRegion::Jp,
            }),
        )
        .await
        .expect("zero score");
    none_handler
        .execute(
            &ctx,
            Some(EventGrade {
                score: 1200,
                region: GradeRegion::Jp,
            }),
        )
        .await
        .expect("unavailable");

    assert_eq!(
        reply.messages(),
        vec![
            "사용법: !이벤트등급 <점수> [jp|us|global] (기본: jp)".to_owned(),
            "사용법: !이벤트등급 <점수> [jp|us|global] (기본: jp)".to_owned(),
            "현재 이벤트 등급 알림을 등록할 수 없습니다.".to_owned(),
        ]
    );
}

fn grade(score: i64, region: GradeRegion) -> EventGrade {
    EventGrade { score, region }
}

fn relay_registrar(now: OffsetDateTime) -> FakeRegistrar {
    FakeRegistrar::ok(EventGradeResponse::Registered {
        region: GradeRegion::As,
        window: Window {
            event_type: EventType::Relay,
            ends_at: Timestamp::new(now + Duration::minutes(95)).expect("ends"),
            reveals_at: Timestamp::new(now + Duration::hours(24)).expect("reveals"),
        },
    })
}

#[tokio::test]
async fn event_grade_formats_registered_window_and_error_outcomes() {
    let db = hololive_dbtest::TestDatabase::new().await;
    let formatter = minimal_formatter(db.pool().clone()).await;
    let reply = FakeReply::plain();
    let command_ctx = cmd("room-eg-2");
    let now = test_now();
    let ctx = DispatchContext {
        cmd: &command_ctx,
        reply: &reply,
        formatter: &formatter,
        now,
    };

    let relay_reg = relay_registrar(now);
    EventGradeHandler::new(Some(relay_reg.clone()))
        .execute(&ctx, Some(grade(42000, GradeRegion::As)))
        .await
        .expect("registered relay");

    EventGradeHandler::new(Some(FakeRegistrar::failing()))
        .execute(&ctx, Some(grade(500, GradeRegion::Us)))
        .await
        .expect("failing");

    EventGradeHandler::new(Some(FakeRegistrar::ok(EventGradeResponse::Unavailable {
        region: GradeRegion::Jp,
    })))
    .execute(&ctx, Some(grade(500, GradeRegion::Jp)))
    .await
    .expect("inactive");

    let messages = reply.messages();
    assert!(
        messages[0].starts_with("Global 릴레이 마라톤에 42000점을 등록했습니다. 종료까지 1h35m0s")
    );
    assert_eq!(
        messages[1],
        "등록 결과를 확인하지 못했습니다. 같은 이벤트에서 다시 입력하면 점수만 안전하게 갱신됩니다."
    );
    assert_eq!(messages[2], "현재 이벤트 등급 알림을 등록할 수 없습니다.");
    assert_eq!(relay_reg.requests.lock().expect("req").len(), 1);
}

#[tokio::test]
async fn event_grade_rejects_mismatched_region_and_rounds_subsecond() {
    let db = hololive_dbtest::TestDatabase::new().await;
    let formatter = minimal_formatter(db.pool().clone()).await;
    let reply = FakeReply::plain();
    let command_ctx = cmd("room-eg-3");
    let now = test_now();
    let ctx = DispatchContext {
        cmd: &command_ctx,
        reply: &reply,
        formatter: &formatter,
        now,
    };

    EventGradeHandler::new(Some(relay_registrar(now)))
        .execute(&ctx, Some(grade(100, GradeRegion::Jp)))
        .await
        .expect("registered region mismatch");
    EventGradeHandler::new(Some(FakeRegistrar::ok(EventGradeResponse::Unavailable {
        region: GradeRegion::Us,
    })))
    .execute(&ctx, Some(grade(100, GradeRegion::Jp)))
    .await
    .expect("unavailable region mismatch");
    EventGradeHandler::new(Some(FakeRegistrar::ok(EventGradeResponse::Registered {
        region: GradeRegion::Us,
        window: Window {
            event_type: EventType::Normal,
            ends_at: Timestamp::new(now + Duration::milliseconds(6500)).expect("ends"),
            reveals_at: Timestamp::new(now + Duration::hours(12)).expect("reveals"),
        },
    })))
    .execute(&ctx, Some(grade(900, GradeRegion::Us)))
    .await
    .expect("normal rounding");

    let messages = reply.messages();
    let unconfirmed = "등록 결과를 확인하지 못했습니다. 같은 이벤트에서 다시 입력하면 점수만 안전하게 갱신됩니다.";
    assert_eq!(messages[0], unconfirmed);
    assert_eq!(messages[1], unconfirmed);
    assert!(messages[2].contains("US 일반 마라톤에 900점을 등록했습니다. 종료까지 7s"));
}
