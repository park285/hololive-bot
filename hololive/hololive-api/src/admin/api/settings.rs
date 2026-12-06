use std::sync::Arc;
use std::time::{Duration, Instant};

use hololive_shared::alarmtiming::{Settings, Targets};
use hololive_shared::httpserver::Reply;
use http::StatusCode;
use serde::{Deserialize, Serialize};
use serde_json::Value;
use tokio::sync::{Mutex, MutexGuard};

use super::reply;
use super::request::Call;
use super::router::Endpoint;
use crate::activity;
use crate::admin::settings::{Applied, Applier, Service};

const MIN_ADVANCE: i64 = 1;
const MAX_ADVANCE: i64 = 24 * 60;

pub(super) struct Gate {
    service: Arc<Service>,
    applier: Arc<Applier>,
    turn: Mutex<()>,
}

#[derive(Serialize)]
struct View<'a, R> {
    status: &'a str,
    #[serde(skip_serializing_if = "Option::is_none")]
    message: Option<&'a str>,
    settings: &'a Settings,
    runtime: R,
}

#[derive(Default, Deserialize)]
#[serde(deny_unknown_fields, rename_all = "camelCase")]
struct Update {
    #[serde(default)]
    alarm_advance_minutes: Option<i64>,
}

impl Gate {
    pub(super) fn new(service: Arc<Service>, applier: Arc<Applier>) -> Self {
        Self {
            service,
            applier,
            turn: Mutex::new(()),
        }
    }

    pub(super) async fn handle(&self, call: &Call, budget: Duration) -> Reply {
        if call.endpoint == Endpoint::Settings {
            self.get(Instant::now() + budget).await
        } else {
            self.update(call, budget).await
        }
    }

    async fn enter(&self, deadline: Instant) -> Option<MutexGuard<'_, ()>> {
        let turn = tokio::time::timeout_at(deadline.into(), self.turn.lock())
            .await
            .ok()?;
        (Instant::now() < deadline).then_some(turn)
    }

    async fn get(&self, deadline: Instant) -> Reply {
        let Some(_turn) = self.enter(deadline).await else {
            tracing::warn!("Failed to get settings");
            return failed("Failed to get settings");
        };
        let settings = self.service.get();
        reply::ok(&View {
            status: "ok",
            message: None,
            settings: &settings,
            runtime: self.applier.runtime(),
        })
    }

    async fn update(&self, call: &Call, budget: Duration) -> Reply {
        let Some(request) = call.decode::<Update>() else {
            tracing::warn!("Invalid request body");
            return reply::bad_request("invalid request body");
        };
        let requested = request.alarm_advance_minutes;
        let minutes = match advance(requested) {
            Ok(minutes) => minutes,
            Err(rejected) => return rejected,
        };
        let deadline = Instant::now() + budget;
        let Some(_turn) = self.enter(deadline).await else {
            tracing::warn!("Failed to update settings");
            return failed("Failed to update settings");
        };
        let mut current = self.service.get();
        let runtime = match minutes {
            Some(minutes) => match self.apply(&mut current, minutes, deadline).await {
                Ok(applied) => applied,
                Err(rejected) => return rejected,
            },
            None => Value::Object(serde_json::Map::new()),
        };
        reply::ok(&View {
            status: "ok",
            message: Some("Settings updated"),
            settings: &current,
            runtime,
        })
    }

    async fn apply(
        &self,
        current: &mut Settings,
        minutes: u16,
        deadline: Instant,
    ) -> Result<Value, Reply> {
        current.alarm_advance_minutes = i64::from(minutes);
        current.target_minutes = Targets::from_advance(minutes).map_or_else(Vec::new, |targets| {
            targets.as_slice().iter().copied().map(i64::from).collect()
        });
        let service = Arc::clone(&self.service);
        let saved = current.clone();
        match tokio::task::spawn_blocking(move || service.update(&saved)).await {
            Ok(Ok(())) => {}
            Ok(Err(error)) => return Err(reply::internal("Failed to update settings", &error)),
            Err(error) => return Err(reply::internal("Failed to update settings", &error)),
        }
        let applied = self.applier.apply(minutes, deadline).await;
        if let Some(error) = applied.error() {
            tracing::warn!(minutes, %error, "알람 사전 알림 시점 적용 확인 실패");
        }
        log_update(current, &applied);
        Ok(serde_json::to_value(&applied).unwrap_or_default())
    }
}

fn advance(requested: Option<i64>) -> Result<Option<u16>, Reply> {
    let Some(minutes) = requested else {
        return Ok(None);
    };
    (MIN_ADVANCE..=MAX_ADVANCE)
        .contains(&minutes)
        .then(|| u16::try_from(minutes).ok())
        .flatten()
        .map(Some)
        .ok_or_else(|| {
            reply::bad_request(&format!(
                "alarmAdvanceMinutes must be between {MIN_ADVANCE} and {MAX_ADVANCE}"
            ))
        })
}

fn log_update(current: &Settings, applied: &Applied) {
    activity!(
        "settings_update",
        "Settings updated",
        alarm_advance_minutes = current.alarm_advance_minutes,
        alarm_requested_advance_minutes = applied.requested,
        alarm_applied = applied.applied(),
        alarm_reason = applied.reason(),
        alarm_target_minutes_count = applied.target_minutes().len(),
    );
}

fn failed(message: &str) -> Reply {
    reply::error(StatusCode::INTERNAL_SERVER_ERROR, message)
}
