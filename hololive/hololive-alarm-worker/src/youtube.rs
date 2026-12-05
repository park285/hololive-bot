use std::fmt::{self, Write as _};

use hololive_shared::contracts::alarm::AlarmKind;

pub mod contentid;
pub mod fence;
pub mod lifecycle;
pub mod payload;
pub mod resolver;
pub mod store;

#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub enum OutboxKind {
    CommunityPost,
    LiveStream,
    NewShort,
    NewVideo,
}

impl OutboxKind {
    pub const ALL: [Self; 4] = [
        Self::CommunityPost,
        Self::LiveStream,
        Self::NewShort,
        Self::NewVideo,
    ];

    pub const fn label(self) -> &'static str {
        match self {
            Self::CommunityPost => "COMMUNITY_POST",
            Self::LiveStream => "LIVE_STREAM",
            Self::NewShort => "NEW_SHORT",
            Self::NewVideo => "NEW_VIDEO",
        }
    }

    pub fn parse(label: &str) -> Option<Self> {
        Self::ALL.into_iter().find(|kind| kind.label() == label)
    }

    pub const fn alarm_kind(self) -> AlarmKind {
        match self {
            Self::NewVideo | Self::LiveStream => AlarmKind::Live,
            Self::NewShort => AlarmKind::Shorts,
            Self::CommunityPost => AlarmKind::Community,
        }
    }
}

impl fmt::Display for OutboxKind {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(self.label())
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum DeliveryStatus {
    Pending,
    Sending,
    Sent,
    Failed,
    Quarantined,
}

impl DeliveryStatus {
    pub const ALL: [Self; 5] = [
        Self::Pending,
        Self::Sending,
        Self::Sent,
        Self::Failed,
        Self::Quarantined,
    ];

    pub const fn label(self) -> &'static str {
        match self {
            Self::Pending => "PENDING",
            Self::Sending => "SENDING",
            Self::Sent => "SENT",
            Self::Failed => "FAILED",
            Self::Quarantined => "QUARANTINED",
        }
    }

    pub fn parse(label: &str) -> Option<Self> {
        Self::ALL.into_iter().find(|status| status.label() == label)
    }
}

impl fmt::Display for DeliveryStatus {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(self.label())
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum LedgerStatus {
    Sent,
    Quarantined,
}

impl LedgerStatus {
    pub const fn label(self) -> &'static str {
        match self {
            Self::Sent => "SENT",
            Self::Quarantined => "QUARANTINED",
        }
    }

    pub fn parse(label: &str) -> Option<Self> {
        [Self::Sent, Self::Quarantined]
            .into_iter()
            .find(|status| status.label() == label)
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum OutboxStatus {
    Pending,
    Sent,
    Failed,
}

impl OutboxStatus {
    pub const fn label(self) -> &'static str {
        match self {
            Self::Pending => "PENDING",
            Self::Sent => "SENT",
            Self::Failed => "FAILED",
        }
    }

    pub fn parse(label: &str) -> Option<Self> {
        [Self::Pending, Self::Sent, Self::Failed]
            .into_iter()
            .find(|status| status.label() == label)
    }
}

fn hex(bytes: &[u8]) -> String {
    bytes
        .iter()
        .fold(String::with_capacity(bytes.len() * 2), |mut text, byte| {
            write!(text, "{byte:02x}").expect("write to string");
            text
        })
}
