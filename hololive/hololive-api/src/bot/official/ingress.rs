use std::sync::Arc;
use std::time::Duration;

use hololive_bot_durability::durability::{InboxMessage, InboxRepository};
use hololive_shared::kakaobot::room_id;
use hololive_shared::privacylog;
use kakaotalk_bot::Event;
use kakaotalk_bot_runtime::{AdmissionOutcome, EventEnvelope, EventSink, SinkError};
use tokio::sync::Notify;
use workercontract::{AdmissionResult, Counters};

use super::message::Message;

const ADMIT_BUDGET: Duration = Duration::from_secs(4);

pub struct InboxSink {
    inbox: InboxRepository,
    wake: Arc<Notify>,
    totals: Arc<Counters>,
}

impl InboxSink {
    pub const fn new(inbox: InboxRepository, wake: Arc<Notify>, totals: Arc<Counters>) -> Self {
        Self {
            inbox,
            wake,
            totals,
        }
    }

    async fn admit_message(&self, message: Message) -> Result<AdmissionOutcome, SinkError> {
        let room = message.room_id();
        let payload = serde_json::to_string(&message).map_err(|error| SinkError::Failed {
            detail: format!("encode kakao official message: {error}"),
        })?;
        let entry = InboxMessage {
            message_id: message.identity(),
            ordering_key: format!("room:{room}"),
            room_id: room,
            payload,
        };
        match self.inbox.within(ADMIT_BUDGET).admit(&entry).await {
            Ok(result) => {
                self.totals.record_admission(result);
                if result == AdmissionResult::Duplicate {
                    return Ok(AdmissionOutcome::AlreadyAccepted);
                }
                self.wake.notify_one();
                Ok(AdmissionOutcome::Accepted)
            }
            Err(error) => {
                self.totals.record_admission(error.admission());
                tracing::error!(error = %error, "admit kakao official message failed");
                Err(SinkError::Failed {
                    detail: error.to_string(),
                })
            }
        }
    }
}

impl EventSink for InboxSink {
    async fn admit(&self, envelope: EventEnvelope) -> Result<AdmissionOutcome, SinkError> {
        match envelope.dispatch.event {
            Event::MessageCreate(event) => self.admit_message(Message::from_event(event)).await,
            Event::Entrance(event) => {
                tracing::info!(
                    chat_id = %privacylog::pseudonym(&room_id(event.bot_group_key.as_str())),
                    "kakao official bot entered a room"
                );
                Ok(AdmissionOutcome::Accepted)
            }
            Event::Leave(event) => {
                tracing::info!(
                    chat_id = %privacylog::pseudonym(&room_id(event.bot_group_key.as_str())),
                    "kakao official bot left a room"
                );
                Ok(AdmissionOutcome::Accepted)
            }
            _ => Ok(AdmissionOutcome::Accepted),
        }
    }
}
