use hololive_shared::contracts::alarm::{AlarmKind, GradeRegion};
use serde::Deserialize;

use super::*;
use crate::bot::command::{
    AlarmSelection, AlarmTarget, BroadcastHistory, BroadcastTime, Calendar, EventGrade, Schedule,
    Upcoming,
};

#[derive(Deserialize)]
struct Vector {
    prefix: String,
    input: String,
    command: ExpectedCommand,
    raw: String,
}

#[derive(Deserialize)]
#[serde(rename_all = "snake_case")]
enum ExpectedSelection {
    All,
    Live,
    Community,
    Shorts,
}

impl From<ExpectedSelection> for AlarmSelection {
    fn from(value: ExpectedSelection) -> Self {
        match value {
            ExpectedSelection::All => Self::All,
            ExpectedSelection::Live => Self::Kind(AlarmKind::Live),
            ExpectedSelection::Community => Self::Kind(AlarmKind::Community),
            ExpectedSelection::Shorts => Self::Kind(AlarmKind::Shorts),
        }
    }
}

#[derive(Deserialize)]
struct ExpectedEventGrade {
    score: i64,
    region: GradeRegion,
}

#[derive(Deserialize)]
#[serde(tag = "type", rename_all = "snake_case")]
enum ExpectedCommand {
    Unknown,
    Help,
    Live {
        member: String,
    },
    SchedulePoster {
        member: String,
    },
    Upcoming {
        member: String,
        limit: i64,
        all: bool,
    },
    Schedule {
        member: String,
        days: i64,
        raw_command: String,
    },
    BroadcastHistory {
        member: String,
        broadcast_type: String,
        topic: String,
        days: i64,
        limit: i64,
    },
    BroadcastTime {
        member: String,
        days: i64,
    },
    BroadcastThumbnail {
        video_id: String,
    },
    AlarmAdd {
        member: String,
        selection: Option<ExpectedSelection>,
    },
    AlarmRemove {
        member: String,
        selection: Option<ExpectedSelection>,
    },
    AlarmList,
    AlarmClear,
    AlarmInvalid,
    EventGrade {
        grade: Option<ExpectedEventGrade>,
    },
    MemberInfo {
        query: String,
    },
    Calendar {
        month: Option<u8>,
        month_offset: i8,
    },
}

impl ExpectedCommand {
    fn into_command(self) -> Command {
        match self {
            Self::Unknown => Command::Unknown,
            Self::Help => Command::Help,
            Self::Live { member } => Command::Live { member },
            Self::SchedulePoster { member } => Command::SchedulePoster { member },
            Self::Upcoming { member, limit, all } => {
                Command::Upcoming(Upcoming { member, limit, all })
            }
            Self::Schedule {
                member,
                days,
                raw_command,
            } => Command::Schedule(Schedule {
                member,
                days,
                raw_command,
            }),
            Self::BroadcastHistory {
                member,
                broadcast_type,
                topic,
                days,
                limit,
            } => Command::BroadcastHistory(BroadcastHistory {
                member,
                broadcast_type,
                topic,
                days,
                limit,
            }),
            Self::BroadcastTime { member, days } => {
                Command::BroadcastTime(BroadcastTime { member, days })
            }
            Self::BroadcastThumbnail { video_id } => Command::BroadcastThumbnail { video_id },
            other => other.into_misc_command(),
        }
    }

    fn into_misc_command(self) -> Command {
        match self {
            Self::AlarmAdd { member, selection } => Command::AlarmAdd(AlarmTarget {
                member,
                selection: selection.map(Into::into),
            }),
            Self::AlarmRemove { member, selection } => Command::AlarmRemove(AlarmTarget {
                member,
                selection: selection.map(Into::into),
            }),
            Self::AlarmList => Command::AlarmList,
            Self::AlarmClear => Command::AlarmClear,
            Self::AlarmInvalid => Command::AlarmInvalid,
            Self::EventGrade { grade } => Command::EventGrade(grade.map(|grade| EventGrade {
                score: grade.score,
                region: grade.region,
            })),
            Self::MemberInfo { query } => Command::MemberInfo { query },
            Self::Calendar {
                month,
                month_offset,
            } => Command::Calendar(Calendar {
                month,
                month_offset,
            }),
            _ => unreachable!("handled in into_command"),
        }
    }
}

#[test]
fn parse_matches_reference_table() {
    let vectors: Vec<Vector> =
        serde_json::from_str(include_str!("testdata/parse.json")).expect("parse vectors");
    assert!(vectors.len() > 150);
    for vector in vectors {
        let parsed = Adapter::new(&vector.prefix).parse(&vector.input);
        let expected = vector.command.into_command();
        let case = format!("{:?} {:?}", vector.prefix, vector.input);
        assert_eq!(parsed.command, expected, "{case}");
        assert_eq!(parsed.raw_message, vector.raw, "{case}");
    }
}

#[test]
fn parse_message_reads_the_webhook_text() {
    let message = Message {
        msg: "!라이브 미코".to_owned(),
        ..Message::default()
    };
    assert_eq!(
        Adapter::new("!").parse_message(&message).command,
        Command::Live {
            member: "미코".to_owned()
        }
    );
}

#[test]
fn prefix_defaults_and_trims() {
    assert_eq!(Adapter::new("   ").prefix(), "!");
    assert_eq!(Adapter::new("  #  ").prefix(), "#");
}

#[test]
fn error_keys_are_unique_snake_case() {
    let mut keys: Vec<&str> = ErrorKey::ALL.iter().map(|key| key.as_str()).collect();
    keys.sort_unstable();
    keys.dedup();
    assert_eq!(keys.len(), ErrorKey::ALL.len());
    assert_eq!(
        ErrorKey::CommandProcessingFailed.as_str(),
        "command_processing_failed"
    );
}
