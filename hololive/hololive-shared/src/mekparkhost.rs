use std::collections::HashMap;
use std::sync::LazyLock;

use serde::Deserialize;

#[cfg(test)]
mod tests;

const HOST_UNIT: &str = "unit-b";
const HOST_SUFFIX: &str = "[유닛b]";

static RULES: LazyLock<Rules> = LazyLock::new(|| {
    serde_json::from_str(include_str!("mekparkhost/rules.json"))
        .expect("embedded mekparkhost rules must decode")
});

#[derive(Deserialize)]
struct Rules {
    units: HashMap<String, Unit>,
    members: Vec<Member>,
}

#[derive(Deserialize)]
struct Unit {
    channel_id: String,
}

#[derive(Deserialize)]
struct Member {
    id: String,
    unit: String,
    name: String,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Host {
    pub id: &'static str,
    pub display_name: String,
}

pub fn supports_hosts(channel_id: &str) -> bool {
    RULES
        .units
        .get(HOST_UNIT)
        .is_some_and(|unit| unit.channel_id == channel_id)
}

pub fn subscription_host(channel_id: &str, host_id: &str) -> Option<Host> {
    if !supports_hosts(channel_id) {
        return None;
    }
    RULES
        .members
        .iter()
        .find(|member| member.unit == HOST_UNIT && member.id == host_id)
        .map(|member| Host {
            id: &member.id,
            display_name: format!("{}{HOST_SUFFIX}", member.name),
        })
}
