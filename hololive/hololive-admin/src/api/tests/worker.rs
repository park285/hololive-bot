use std::sync::{Arc, Mutex, PoisonError};

use hololive_api_shared::alarmhttp::fixture::{Answer, Responder, Seen};
use hololive_shared::alarmtiming::Targets;
use hololive_shared::contracts::alarm::subscription::{ADVANCE_PATH, AdvanceMinutes};
use serde_json::json;
use tokio::sync::{Notify, Semaphore};

const INVALID: &str =
    r#"{"success":false,"error":"invalid_request_body","message":"invalid request body"}"#;

pub struct Worker {
    targets: Mutex<Vec<u16>>,
    held: Vec<u16>,
    entered: Notify,
    release: Semaphore,
}

impl Worker {
    pub fn new(held: &[u16]) -> Arc<Self> {
        Arc::new(Self {
            targets: Mutex::new(vec![5, 3, 1]),
            held: held.to_vec(),
            entered: Notify::new(),
            release: Semaphore::new(0),
        })
    }

    pub fn targets(&self) -> Vec<u16> {
        self.targets
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .clone()
    }

    pub async fn entered(&self) {
        self.entered.notified().await;
    }

    pub fn release(&self, held: usize) {
        self.release.add_permits(held);
    }

    pub fn responder(self: &Arc<Self>) -> Responder {
        let worker = Arc::clone(self);
        Arc::new(move |seen: &Seen| -> Answer {
            let worker = Arc::clone(&worker);
            let minutes = (seen.path == ADVANCE_PATH)
                .then(|| serde_json::from_str::<AdvanceMinutes>(&seen.body).ok())
                .flatten()
                .map(|request| request.minutes);
            Box::pin(async move { worker.answer(minutes).await })
        })
    }

    async fn answer(&self, minutes: Option<u16>) -> (u16, String) {
        let Some(targets) = minutes.and_then(Targets::from_advance) else {
            return (400, INVALID.to_owned());
        };
        if minutes.is_some_and(|minutes| self.held.contains(&minutes)) {
            self.entered.notify_one();
            self.release.acquire().await.expect("release").forget();
        }
        let targets = targets.as_slice().to_vec();
        targets.clone_into(&mut self.targets.lock().unwrap_or_else(PoisonError::into_inner));
        let body = json!({"success": true, "data": {"target_minutes": targets}});
        (200, body.to_string())
    }
}
