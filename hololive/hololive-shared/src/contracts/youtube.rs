use std::fmt;

use serde::{Deserialize, Serialize};

use super::alarm::AlarmKind;

#[derive(
    Clone, Copy, Debug, Default, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize, Deserialize,
)]
#[serde(rename_all = "SCREAMING_SNAKE_CASE")]
pub enum OutboxKind {
    CommunityPost,
    LiveStream,
    NewShort,
    #[default]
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
