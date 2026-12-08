use hololive_shared::sha256::{Sha256, sha256};

use super::hex;
use super::payload::{Broadcast, Event};

#[cfg(test)]
mod tests;

const EVENT_KEY_LIMIT: usize = 512;
const DEDUPE_KEY_LIMIT: usize = 768;
const SEND_UNIT_SIZE: usize = 10;
const LIVE_CATCHUP: &str = "live_catchup";
const GROUP_PREFIX: &str = "alarm-group-v1:";
const GROUP_DOMAIN: &str = "alarm-dispatch-group-v1";
const SEND_UNIT_DOMAIN: &str = "alarm-send-unit-v1";
const SEND_UNIT_REQUEST_PREFIX: &str = "hololive-alarm:";
const OUTBOX_DOMAIN: &str = "youtube-outbox-delivery-v1";
const OUTBOX_REQUEST_PREFIX: &str = "hololive-outbox:";

impl Event {
    pub fn key(&self) -> String {
        let raw = match self {
            Self::Broadcast(broadcast) => broadcast.raw_key(),
            Self::Celebration(celebration) => format!("celebration:{}", celebration.identity()),
            Self::XSpace(space) => format!("x-space:start:{}", space.space_id),
            Self::EventGrade(grade) => format!("event-grade:{}", grade.request_id),
        };
        if raw.len() <= EVENT_KEY_LIMIT {
            raw
        } else {
            format!("event_sha:{}", hex(&sha256(raw.as_bytes())))
        }
    }

    pub fn category(&self) -> String {
        match self {
            Self::Broadcast(broadcast) => broadcast.category(),
            Self::Celebration(_) => "celebration".to_owned(),
            Self::XSpace(_) => "x_space".to_owned(),
            Self::EventGrade(_) => "event_grade".to_owned(),
        }
    }

    pub fn channel_id(&self) -> &str {
        match self {
            Self::Broadcast(broadcast) => broadcast.channel_id(),
            Self::Celebration(celebration) => &celebration.channel_id,
            Self::XSpace(space) => &space.channel_id,
            Self::EventGrade(_) => "",
        }
    }

    pub fn stream_id(&self) -> &str {
        match self {
            Self::Broadcast(broadcast) => broadcast.stream.as_ref().map_or("", |stream| &stream.id),
            Self::XSpace(space) => &space.space_id,
            Self::Celebration(_) | Self::EventGrade(_) => "",
        }
    }

    pub fn group_key(&self, room: &str) -> String {
        let room = room.trim();
        let sum = match self {
            Self::Broadcast(broadcast) => {
                let phase = if broadcast.is_starting() {
                    "starting"
                } else {
                    "prelive"
                };
                let minutes = broadcast.minutes_until.to_string();
                digest(&[GROUP_DOMAIN, room, "notification", "LIVE", phase, &minutes])
            }
            Self::Celebration(celebration) => {
                let member = celebration.member_id.to_string();
                digest(&[
                    GROUP_DOMAIN,
                    room,
                    "celebration",
                    celebration.kind.label(),
                    &member,
                ])
            }
            Self::XSpace(space) => digest(&[GROUP_DOMAIN, room, "x-space", &space.space_id]),
            Self::EventGrade(grade) => {
                let request = grade.request_id.to_string();
                digest(&[GROUP_DOMAIN, room, "event-grade", &request])
            }
        };
        format!("{GROUP_PREFIX}{}", hex(&sum))
    }
}

impl Broadcast {
    fn channel_id(&self) -> &str {
        self.channel
            .as_ref()
            .map(|channel| channel.id.as_str())
            .filter(|id| !id.is_empty())
            .or_else(|| {
                self.stream
                    .as_ref()
                    .map(|stream| stream.channel_id.as_str())
            })
            .unwrap_or_default()
    }

    fn category(&self) -> String {
        if self.is_live_catchup() {
            LIVE_CATCHUP.to_owned()
        } else {
            self.minutes_until.to_string()
        }
    }

    fn scheduled_minute(&self) -> i64 {
        if self.is_live_catchup() {
            return 0;
        }
        self.stream
            .as_ref()
            .and_then(|stream| stream.start_scheduled)
            .filter(|at| !at.is_zero())
            .map_or(0, |at| at.get().unix_timestamp().div_euclid(60) * 60)
    }

    fn raw_key(&self) -> String {
        let channel = self.channel_id();
        let stream = self.stream.as_ref().map_or("", |stream| stream.id.as_str());
        let scheduled = self.scheduled_minute();
        let category = self.category();
        match self.schedule_change_previous_start.trim() {
            "" => format!("live:{channel}:{stream}:{scheduled}:{category}:LIVE"),
            previous => {
                format!("schedule:{channel}:{stream}:{previous}:{scheduled}:{category}:LIVE")
            }
        }
    }
}

pub fn dedupe_key(room: &str, event_key: &str) -> String {
    let key = format!("v2:room:{room}:event:{event_key}");
    if key.len() <= DEDUPE_KEY_LIMIT {
        key
    } else {
        format!(
            "v2:room:{room}:event_sha:{}",
            hex(&sha256(event_key.as_bytes()))
        )
    }
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct SendUnit {
    pub key: String,
    pub client_request_id: String,
    pub members: Vec<usize>,
}

pub fn send_units(deliveries: &[(&str, &str)]) -> Vec<SendUnit> {
    let mut order: Vec<usize> = (0..deliveries.len()).collect();
    order.sort_by(|&left, &right| deliveries[left].cmp(&deliveries[right]));
    order
        .chunk_by(|&left, &right| deliveries[left].0 == deliveries[right].0)
        .flat_map(|group| group.chunks(SEND_UNIT_SIZE))
        .map(|members| {
            let group = deliveries[members[0]].0;
            let parts: Vec<&str> = [SEND_UNIT_DOMAIN, group]
                .into_iter()
                .chain(members.iter().map(|&member| deliveries[member].1))
                .collect();
            let sum = digest(&parts);
            SendUnit {
                key: hex(&sum),
                client_request_id: format!("{SEND_UNIT_REQUEST_PREFIX}{}", hex(&sum[..16])),
                members: members.to_vec(),
            }
        })
        .collect()
}

pub fn outbox_request_id(room: &str, dedupe_keys: &[&str]) -> String {
    let parts: Vec<&str> = [OUTBOX_DOMAIN, room.trim()]
        .into_iter()
        .chain(dedupe_keys.iter().map(|key| key.trim()))
        .collect();
    format!("{OUTBOX_REQUEST_PREFIX}{}", hex(&digest(&parts)[..16]))
}

fn digest(parts: &[&str]) -> [u8; 32] {
    let mut hasher = Sha256::new();
    for (index, part) in parts.iter().enumerate() {
        if index > 0 {
            hasher.update(&[0_u8]);
        }
        hasher.update(part.as_bytes());
    }
    hasher.finish()
}
