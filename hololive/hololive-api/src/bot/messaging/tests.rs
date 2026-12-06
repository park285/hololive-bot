use hololive_shared::contracts::alarm::AlarmKind;
use serde::Deserialize;
use serde_json::{Value, json};

use super::*;
use crate::bot::command::{AlarmSelection, AlarmTarget};

#[derive(Deserialize)]
struct Vector {
    prefix: String,
    input: String,
    #[serde(rename = "type")]
    kind: String,
    params: Value,
    raw: String,
}

fn alarm_json(target: Option<&AlarmTarget>) -> Value {
    let (member, selection) = target.map_or(("", None), |target| {
        (target.member.as_str(), target.selection)
    });
    let kind = match selection {
        None => "",
        Some(AlarmSelection::All) => "전체",
        Some(AlarmSelection::Kind(AlarmKind::Live)) => "방송",
        Some(AlarmSelection::Kind(AlarmKind::Community)) => "커뮤니티",
        Some(AlarmSelection::Kind(_)) => "쇼츠",
    };
    json!({"Action": "", "Member": member, "Type": kind})
}

fn go_shape(command: &Command) -> Value {
    match command {
        Command::Unknown => Value::Null,
        Command::Help => json!({}),
        Command::Live { member } | Command::SchedulePoster { member } => json!({"Member": member}),
        Command::Upcoming(p) => json!({"Member": p.member, "Limit": p.limit, "All": p.all}),
        Command::Schedule(p) => {
            json!({"Member": p.member, "Days": p.days, "RawCommand": p.raw_command})
        }
        Command::BroadcastHistory(p) => json!({
            "Member": p.member, "Type": p.broadcast_type, "Topic": p.topic,
            "Days": p.days, "Limit": p.limit,
        }),
        Command::BroadcastTime(p) => json!({"Member": p.member, "Days": p.days}),
        Command::BroadcastThumbnail { video_id } => json!({"VideoID": video_id}),
        Command::AlarmAdd(target) | Command::AlarmRemove(target) => alarm_json(Some(target)),
        Command::AlarmList | Command::AlarmClear | Command::AlarmInvalid => alarm_json(None),
        Command::EventGrade(grade) => grade.map_or_else(
            || json!({"Score": 0, "Region": ""}),
            |grade| json!({"Score": grade.score, "Region": grade.region.code()}),
        ),
        Command::MemberInfo { query } => json!({"Query": query}),
        Command::Calendar(p) => {
            json!({"Month": p.month.unwrap_or_default(), "MonthOffset": p.month_offset})
        }
    }
}

#[test]
fn parse_matches_go_reference_table() {
    let vectors: Vec<Vector> =
        serde_json::from_str(include_str!("testdata/parse.json")).expect("parse vectors");
    assert!(vectors.len() > 150);
    for vector in vectors {
        let parsed = Adapter::new(&vector.prefix).parse(&vector.input);
        let case = format!("{:?} {:?}", vector.prefix, vector.input);
        assert_eq!(
            parsed.command.command_type().as_str(),
            vector.kind,
            "{case}"
        );
        assert_eq!(go_shape(&parsed.command), vector.params, "{case}");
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
