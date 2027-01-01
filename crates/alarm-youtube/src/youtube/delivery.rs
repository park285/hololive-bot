use std::time::SystemTime;

use super::DeliveryStatus;

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Delivery {
    pub id: i64,
    pub outbox_id: i64,
    pub room_id: String,
    pub status: DeliveryStatus,
    pub attempt_count: i32,
    pub next_attempt_at: SystemTime,
    pub created_at: SystemTime,
    pub locked_at: Option<SystemTime>,
    pub locked_by: Option<String>,
    pub sent_at: Option<SystemTime>,
    pub error: String,
    pub row_version: i64,
}
