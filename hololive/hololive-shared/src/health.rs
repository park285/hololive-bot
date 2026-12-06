#[cfg(test)]
mod tests;

use std::collections::BTreeMap;
use std::sync::{Mutex, PoisonError};
use std::time::{Duration, Instant};

use hololive_process::duration;
use serde::Serialize;

const DEFAULT_VERSION: &str = "dev";

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize)]
pub struct Component {
    pub ready: bool,
    pub degraded: bool,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize)]
pub struct Response {
    pub status: &'static str,
    pub version: String,
    pub uptime: String,
    pub goroutines: usize,
    #[serde(skip_serializing_if = "BTreeMap::is_empty")]
    pub components: BTreeMap<String, Component>,
}

pub struct Health {
    version: String,
    started: Instant,
    components: Mutex<BTreeMap<String, Component>>,
}

impl Health {
    pub fn new(version: &str) -> Self {
        Self {
            version: if version.is_empty() {
                DEFAULT_VERSION.to_owned()
            } else {
                version.to_owned()
            },
            started: Instant::now(),
            components: Mutex::new(BTreeMap::new()),
        }
    }

    pub fn version(&self) -> &str {
        &self.version
    }

    pub fn uptime(&self) -> String {
        round_to_second(self.started.elapsed())
    }

    pub fn set_component(&self, name: &str, component: Component) {
        self.lock().insert(name.to_owned(), component);
    }

    pub fn remove_component(&self, name: &str) {
        self.lock().remove(name);
    }

    pub fn response(&self) -> Response {
        Response {
            status: "ok",
            version: self.version.clone(),
            uptime: self.uptime(),
            goroutines: alive_tasks(),
            components: self.lock().clone(),
        }
    }

    pub fn readiness(&self) -> (Response, bool) {
        let mut response = self.response();
        let ready = response
            .components
            .values()
            .all(|component| component.ready);
        if !ready {
            response.status = "not_ready";
        }
        (response, ready)
    }

    fn lock(&self) -> std::sync::MutexGuard<'_, BTreeMap<String, Component>> {
        self.components
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
    }
}

fn alive_tasks() -> usize {
    tokio::runtime::Handle::try_current().map_or(0, |handle| handle.metrics().num_alive_tasks())
}

pub fn round_to_second(elapsed: Duration) -> String {
    let seconds = (elapsed + Duration::from_millis(500)).as_secs();
    duration::format(Duration::from_secs(seconds))
}
