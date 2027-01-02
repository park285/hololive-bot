use std::collections::HashMap;

use hololive_alarm_core::ledger::{Claim, Leased, Unit};
use hololive_alarm_core::payload::Event;

const NO_STREAM: &str = "alarm notification stream is nil";
const NO_TARGET: &str = "alarm notification has no YouTube target";

#[derive(Clone, Debug, PartialEq, Eq)]
pub(super) struct Group {
    pub(super) unit: Unit,
    pub(super) room_id: String,
    pub(super) members: Vec<Leased>,
    pub(super) invalid: Option<&'static str>,
}

impl Group {
    pub(super) fn claims(&self) -> Vec<Claim> {
        self.members
            .iter()
            .map(|member| member.delivery.claim)
            .collect()
    }

    pub(super) fn unpinned(&self) -> bool {
        self.members.iter().any(|member| member.delivery.unpinned)
    }

    pub(super) fn events(&self) -> Vec<&Event> {
        self.members.iter().map(|member| &member.event).collect()
    }
}

pub(super) fn group(leased: Vec<Leased>) -> Vec<Group> {
    let mut groups = Vec::new();
    let mut indices = HashMap::new();
    for member in leased {
        let invalid = invalid(&member.event);
        let key = (invalid.is_some(), member.delivery.unit.id);
        let index = indices.entry(key).or_insert_with(|| {
            let index = groups.len();
            groups.push(Group {
                unit: member.delivery.unit.clone(),
                room_id: member.delivery.room_id.clone(),
                members: Vec::with_capacity(1),
                invalid,
            });
            index
        });
        groups[*index].members.push(member);
    }
    groups
}

fn invalid(event: &Event) -> Option<&'static str> {
    let Event::Broadcast(broadcast) = event else {
        return None;
    };
    match &broadcast.stream {
        None => Some(NO_STREAM),
        Some(stream) if stream.id.is_empty() => Some(NO_TARGET),
        Some(_) => None,
    }
}
