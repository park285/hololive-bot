#[cfg(test)]
mod tests;

use std::collections::BTreeMap;
use std::sync::{Mutex, PoisonError};
use std::time::{Duration, Instant};

use jsonv::{Member, Object, Value};

use crate::godur;

const DEFAULT_VERSION: &str = "dev";

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct Component {
    pub ready: bool,
    pub degraded: bool,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Response {
    pub status: &'static str,
    pub version: String,
    pub uptime: String,
    pub goroutines: usize,
    pub components: BTreeMap<String, Component>,
}

impl Response {
    pub fn to_json(&self) -> Value {
        let mut members = vec![
            Member::new("status", Value::String(self.status.to_owned())),
            Member::new("version", Value::String(self.version.clone())),
            Member::new("uptime", Value::String(self.uptime.clone())),
            Member::new("goroutines", Value::Uint(self.goroutines as u64)),
        ];
        if !self.components.is_empty() {
            let components = self.components.iter().map(|(name, component)| {
                Member::new(
                    name.clone(),
                    Object::with([
                        Member::new("ready", Value::Bool(component.ready)),
                        Member::new("degraded", Value::Bool(component.degraded)),
                    ]),
                )
            });
            members.push(Member::new("components", Object::with(components)));
        }
        Value::Object(Object::with(members))
    }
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
    godur::format(Duration::from_secs(seconds))
}
