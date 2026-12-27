use std::collections::HashMap;

use hololive_shared::rfc3339::Timestamp;
use serde::{Deserialize, Serialize};
use time::{OffsetDateTime, UtcOffset};

use super::{Error, MAX_REPLAY_SIZE};

const STORED_ZONE: UtcOffset = match UtcOffset::from_hms(9, 0, 0) {
    Ok(offset) => offset,
    Err(_) => panic!("KST offset is valid"),
};
const MAX_ERROR_CODE: usize = 64;

#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum Status {
    Pending,
    Retry,
    Leased,
    Sending,
    Sent,
    Dlq,
    Quarantined,
    Cancelled,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, thiserror::Error)]
#[error("unknown dispatch status")]
pub struct ParseStatusError;

impl Status {
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::Pending => "pending",
            Self::Retry => "retry",
            Self::Leased => "leased",
            Self::Sending => "sending",
            Self::Sent => "sent",
            Self::Dlq => "dlq",
            Self::Quarantined => "quarantined",
            Self::Cancelled => "cancelled",
        }
    }
}

impl std::str::FromStr for Status {
    type Err = ParseStatusError;

    fn from_str(value: &str) -> Result<Self, Self::Err> {
        [
            Self::Pending,
            Self::Retry,
            Self::Leased,
            Self::Sending,
            Self::Sent,
            Self::Dlq,
            Self::Quarantined,
            Self::Cancelled,
        ]
        .into_iter()
        .find(|status| status.as_str() == value)
        .ok_or(ParseStatusError)
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub struct DeliveryId(i64);

impl DeliveryId {
    pub const fn get(self) -> i64 {
        self.0
    }
}

impl std::str::FromStr for DeliveryId {
    type Err = Error;

    fn from_str(value: &str) -> Result<Self, Self::Err> {
        value
            .parse::<i64>()
            .ok()
            .filter(|id| *id > 0 && id.to_string() == value)
            .map(Self)
            .ok_or(Error::InvalidInput)
    }
}

pub(super) fn stored(at: OffsetDateTime) -> Timestamp {
    Timestamp::new(at.to_offset(STORED_ZONE))
        .unwrap_or_else(|| Timestamp::new(at).unwrap_or_default())
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct Delivery {
    pub id: String,
    pub event_id: String,
    pub room_id: String,
    pub send_unit_id: String,
    pub alarm_type: String,
    pub channel_id: String,
    pub stream_id: String,
    pub status: String,
    pub attempt_count: i32,
    pub error_code: String,
    pub next_attempt_at: Timestamp,
    pub created_at: Timestamp,
    pub updated_at: Timestamp,
    pub lock_expires_at: Option<Timestamp>,
    pub sending_at: Option<Timestamp>,
    pub sent_at: Option<Timestamp>,
    pub dlq_at: Option<Timestamp>,
    pub quarantined_at: Option<Timestamp>,
    pub cancelled_at: Option<Timestamp>,
}

impl Delivery {
    fn is(&self, status: Status) -> bool {
        self.status == status.as_str()
    }

    fn terminal_failure(&self) -> bool {
        self.is(Status::Dlq) || self.is(Status::Quarantined)
    }
}

#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct FilterInput {
    pub status: String,
    pub room_id: String,
    pub channel_id: String,
    pub before_id: String,
    pub alarm_type: String,
    pub error_code: String,
}

#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct Filter {
    pub status: Option<Status>,
    pub room_id: Option<String>,
    pub channel_id: Option<String>,
    pub before: Option<DeliveryId>,
    pub alarm_type: Option<String>,
    pub error_code: Option<String>,
}

fn present(value: String) -> Option<String> {
    (!value.is_empty()).then_some(value)
}

impl Filter {
    pub fn parse(input: FilterInput) -> Result<Self, Error> {
        let status = match input.status.as_str() {
            "" => None,
            raw => Some(raw.parse().map_err(|_| Error::InvalidInput)?),
        };
        let texts = [
            (&input.room_id, 100),
            (&input.channel_id, 64),
            (&input.alarm_type, 64),
        ];
        if !texts.iter().all(|(value, limit)| valid_text(value, *limit))
            || !(input.error_code.is_empty() || valid_error_code(&input.error_code))
        {
            return Err(Error::InvalidInput);
        }
        let before = match input.before_id.as_str() {
            "" => None,
            raw => Some(raw.parse()?),
        };
        Ok(Self {
            status,
            room_id: present(input.room_id),
            channel_id: present(input.channel_id),
            before,
            alarm_type: present(input.alarm_type),
            error_code: present(input.error_code),
        })
    }
}

fn valid_error_code(code: &str) -> bool {
    let bytes = code.as_bytes();
    bytes.first().is_some_and(u8::is_ascii_lowercase)
        && bytes.len() <= MAX_ERROR_CODE
        && bytes
            .iter()
            .all(|byte| byte.is_ascii_lowercase() || byte.is_ascii_digit() || *byte == b'_')
}

pub(super) fn valid_text(value: &str, limit: usize) -> bool {
    value.chars().count() <= limit && value.trim() == value && !value.chars().any(char::is_control)
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct Page {
    pub items: Vec<Delivery>,
    pub next_before_id: String,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct StatusCount {
    pub status: String,
    pub count: String,
    pub oldest_at: Timestamp,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct Summary {
    pub counts: Vec<StatusCount>,
    pub observed_at: Timestamp,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize)]
pub struct FailureCount {
    pub value: String,
    pub count: String,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct FailureBreakdown {
    pub total: String,
    pub error_codes: Vec<FailureCount>,
    pub alarm_types: Vec<FailureCount>,
    pub channels: Vec<FailureCount>,
    pub rooms: Vec<FailureCount>,
    pub observed_at: Timestamp,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields, rename_all = "camelCase")]
pub struct Revision {
    #[serde(default)]
    pub id: String,
    #[serde(default)]
    pub updated_at: Timestamp,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct Detail {
    pub delivery: Delivery,
    pub group: Vec<Delivery>,
    pub group_truncated: bool,
    pub replay_targets: Vec<Revision>,
    pub replay_blocked: &'static str,
}

#[derive(Clone, Debug, Default, PartialEq, Eq, Deserialize)]
#[serde(deny_unknown_fields, rename_all = "camelCase")]
pub struct RequeueRequest {
    #[serde(default)]
    pub operator_id: String,
    #[serde(default)]
    pub reason: String,
    #[serde(default)]
    pub duplicate_risk_ack: bool,
    #[serde(default)]
    pub targets: Vec<Revision>,
}

#[derive(Clone, Debug, Default, PartialEq, Eq, Deserialize)]
#[serde(deny_unknown_fields, rename_all = "camelCase")]
pub struct SettleRequest {
    #[serde(default)]
    pub operator_id: String,
    #[serde(default)]
    pub reason: String,
    #[serde(default)]
    pub action: String,
    #[serde(default)]
    pub targets: Vec<Revision>,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Audit {
    pub operator_id: String,
    pub reason: String,
}

impl Audit {
    fn parse(operator_id: String, reason: String) -> Option<Self> {
        (!operator_id.is_empty()
            && !reason.is_empty()
            && valid_text(&operator_id, 128)
            && valid_text(&reason, 1024))
        .then_some(Self {
            operator_id,
            reason,
        })
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Target {
    pub id: DeliveryId,
    pub updated_at: OffsetDateTime,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Replay {
    pub audit: Audit,
    pub targets: Vec<Target>,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum SettleAction {
    Cancel,
    Quarantine,
}

impl SettleAction {
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::Cancel => "cancel",
            Self::Quarantine => "quarantine",
        }
    }
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Settle {
    pub audit: Audit,
    pub action: SettleAction,
    pub targets: Vec<Target>,
}

impl RequeueRequest {
    pub fn validate(self, addressed: DeliveryId) -> Result<Replay, Error> {
        let audit = Audit::parse(self.operator_id, self.reason)
            .filter(|_| self.duplicate_risk_ack)
            .ok_or(Error::InvalidInput)?;
        let targets = targets(&self.targets, addressed)?;
        Ok(Replay { audit, targets })
    }
}

impl SettleRequest {
    pub fn validate(self, addressed: DeliveryId) -> Result<Settle, Error> {
        let action = match self.action.as_str() {
            "cancel" => SettleAction::Cancel,
            "quarantine" => SettleAction::Quarantine,
            _ => return Err(Error::InvalidInput),
        };
        let audit = Audit::parse(self.operator_id, self.reason).ok_or(Error::InvalidInput)?;
        let targets = targets(&self.targets, addressed)?;
        Ok(Settle {
            audit,
            action,
            targets,
        })
    }
}

fn targets(revisions: &[Revision], addressed: DeliveryId) -> Result<Vec<Target>, Error> {
    if revisions.is_empty() || revisions.len() > MAX_REPLAY_SIZE {
        return Err(Error::InvalidInput);
    }
    let mut targets: Vec<Target> = Vec::with_capacity(revisions.len());
    for revision in revisions {
        let id: DeliveryId = revision.id.parse()?;
        let at = revision.updated_at;
        if at.is_zero() || at.get().year() < 1 || targets.iter().any(|seen| seen.id == id) {
            return Err(Error::InvalidInput);
        }
        targets.push(Target {
            id,
            updated_at: at.get(),
        });
    }
    if !targets.iter().any(|target| target.id == addressed) {
        return Err(Error::InvalidInput);
    }
    Ok(targets)
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize)]
pub struct Replayed {
    pub ids: Vec<String>,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct Action {
    pub id: String,
    pub delivery_id: String,
    pub action: String,
    pub operator_id: String,
    pub reason: String,
    pub from_status: String,
    pub to_status: String,
    pub duplicate_risk_ack: bool,
    pub created_at: Timestamp,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct ActionPage {
    pub items: Vec<Action>,
    pub next_before_id: String,
}

pub(super) struct GroupItem {
    pub(super) delivery: Delivery,
    pub(super) id: DeliveryId,
    pub(super) updated_at: OffsetDateTime,
}

pub(super) fn replay_block(group: &[GroupItem]) -> &'static str {
    let Some(first) = group.first() else {
        return "not_found";
    };
    if group.len() > MAX_REPLAY_SIZE {
        return "group_too_large";
    }
    for item in group.iter().map(|item| &item.delivery) {
        if !item.terminal_failure() || item.sent_at.is_some() || item.cancelled_at.is_some() {
            return "group_not_terminal_failure";
        }
        if item.room_id != first.delivery.room_id
            || item.send_unit_id != first.delivery.send_unit_id
        {
            return "group_identity_mismatch";
        }
    }
    ""
}

pub(super) fn validate_replay(group: &[GroupItem], targets: &[Target]) -> Result<(), Error> {
    if !replay_block(group).is_empty() {
        return Err(Error::Conflict);
    }
    validate_revisions(group, targets)
}

pub(super) fn validate_settlement(group: &[GroupItem], settle: &Settle) -> Result<(), Error> {
    if group.is_empty() || group.len() > MAX_REPLAY_SIZE {
        return Err(Error::Conflict);
    }
    if group
        .iter()
        .any(|item| !item.delivery.terminal_failure() || item.delivery.cancelled_at.is_some())
    {
        return Err(Error::Conflict);
    }
    let changed = settle.action == SettleAction::Cancel
        || group.iter().any(|item| item.delivery.is(Status::Dlq));
    if !changed {
        return Err(Error::Conflict);
    }
    validate_revisions(group, &settle.targets)
}

fn validate_revisions(group: &[GroupItem], targets: &[Target]) -> Result<(), Error> {
    if group.len() != targets.len() {
        return Err(Error::Conflict);
    }
    let revisions: HashMap<DeliveryId, OffsetDateTime> = targets
        .iter()
        .map(|target| (target.id, target.updated_at))
        .collect();
    let current = group
        .iter()
        .all(|item| revisions.get(&item.id) == Some(&item.updated_at));
    if current {
        Ok(())
    } else {
        Err(Error::Conflict)
    }
}

pub(super) fn quarantine_ids(group: &[GroupItem], action: SettleAction) -> Vec<i64> {
    if action == SettleAction::Cancel {
        return Vec::new();
    }
    group
        .iter()
        .filter(|item| !item.delivery.is(Status::Quarantined))
        .map(|item| item.id.get())
        .collect()
}
