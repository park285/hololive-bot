use super::{
    KEY_CACHE_FIELD, KEY_CACHE_KEY, KEY_CHAT_ID, KEY_ROOM_ID, PSEUDONYM_PREFIX, UNKNOWN_TOKEN,
    identifier_token, is_canonical_room_id, pseudonym, redact_cache_key,
};

const PLAIN_ROOM: &str = "상대방닉네임 님과의 대화";
const COLON_ROOM: &str = "공지: 상대방닉네임 님과의 대화";
const CANONICAL_ROOM: &str = "18446744073709551615";
const STREAM_ID: &str = "dQw4w9WgXcQ";
const CHANNEL_ID: &str = "UC1DCedRgGHBdm81E1llLhOQ";
const SCHEDULE_UNIX: &str = "1785499200";
const TITLE_FINGER: &str = "aaf2320646108059";
const NOTIFY_CATEGORY: &str = "10m";

fn join(parts: &[&str]) -> String {
    parts.join(":")
}

#[test]
fn wire_names_match_the_go_constants() {
    assert_eq!(
        (KEY_ROOM_ID, KEY_CHAT_ID, KEY_CACHE_KEY, KEY_CACHE_FIELD),
        ("room_id", "chat_id", "key", "field")
    );
}

#[test]
fn canonical_identifiers_stay_readable() {
    for room in ["0", "123456789", " 18446744073709551615 "] {
        assert_eq!(identifier_token(room), room.trim());
    }
}

#[test]
fn non_canonical_identifiers_become_stable_distinct_pseudonyms() {
    let title = "룸제목 - 상대방 닉네임";
    let token = identifier_token(title);
    assert!(!token.contains(title));
    assert!(token.starts_with(PSEUDONYM_PREFIX), "{token}");
    assert_eq!(token.len(), PSEUDONYM_PREFIX.len() + 16);
    assert_eq!(token, identifier_token(title));
    assert_ne!(token, identifier_token(&format!("{title}2")));
}

#[test]
fn blank_identifiers_become_unknown() {
    for value in ["", "   "] {
        assert_eq!(identifier_token(value), UNKNOWN_TOKEN);
        assert_eq!(pseudonym(value), UNKNOWN_TOKEN);
    }
}

#[test]
fn pseudonyms_never_echo_their_input() {
    for value in ["검색어", "미코", "1234567890123456789", "user@example.com"] {
        let token = pseudonym(value);
        assert!(!token.contains(value));
        assert_eq!(token, pseudonym(value));
    }
}

#[test]
fn canonical_room_ids_are_plain_ascii_digits() {
    let cases = [
        ("", false),
        ("0", true),
        ("18446744073709551615", true),
        ("12a", false),
        (" 12", false),
        ("12\n", false),
        ("１２３", false),
        ("룸제목", false),
    ];
    for (value, want) in cases {
        assert_eq!(is_canonical_room_id(value), want, "{value:?}");
    }
}

struct Case {
    key: String,
    prefix: &'static str,
    tail: String,
    room: &'static str,
}

const fn case(key: String, prefix: &'static str, tail: String, room: &'static str) -> Case {
    Case {
        key,
        prefix,
        tail,
        room,
    }
}

fn claim_cases() -> [Case; 3] {
    [
        case(
            format!(
                "notified:claim:{PLAIN_ROOM}:{}",
                join(&[STREAM_ID, SCHEDULE_UNIX, NOTIFY_CATEGORY])
            ),
            "notified:claim:",
            join(&[STREAM_ID, SCHEDULE_UNIX, NOTIFY_CATEGORY]),
            PLAIN_ROOM,
        ),
        case(
            format!(
                "notified:claim:event:{PLAIN_ROOM}:{}",
                join(&[CHANNEL_ID, SCHEDULE_UNIX, TITLE_FINGER, NOTIFY_CATEGORY])
            ),
            "notified:claim:event:",
            join(&[CHANNEL_ID, SCHEDULE_UNIX, TITLE_FINGER, NOTIFY_CATEGORY]),
            PLAIN_ROOM,
        ),
        case(
            format!(
                "notified:upcoming:event:{PLAIN_ROOM}:{}",
                join(&[CHANNEL_ID, SCHEDULE_UNIX, TITLE_FINGER])
            ),
            "notified:upcoming:event:",
            join(&[CHANNEL_ID, SCHEDULE_UNIX, TITLE_FINGER]),
            PLAIN_ROOM,
        ),
    ]
}

fn schedule_cases() -> [Case; 4] {
    [
        case(
            format!(
                "notified:schedule:transition:room:{PLAIN_ROOM}:{}",
                join(&[STREAM_ID, SCHEDULE_UNIX, "1785502800"])
            ),
            "notified:schedule:transition:room:",
            join(&[STREAM_ID, SCHEDULE_UNIX, "1785502800"]),
            PLAIN_ROOM,
        ),
        case(
            format!(
                "notified:schedule:index:{PLAIN_ROOM}:{}",
                join(&[CHANNEL_ID, TITLE_FINGER])
            ),
            "notified:schedule:index:",
            join(&[CHANNEL_ID, TITLE_FINGER]),
            PLAIN_ROOM,
        ),
        case(
            format!(
                "notified:schedule:transition:event:{PLAIN_ROOM}:{}",
                join(&[CHANNEL_ID, TITLE_FINGER, SCHEDULE_UNIX, "1785502800"])
            ),
            "notified:schedule:transition:event:",
            join(&[CHANNEL_ID, TITLE_FINGER, SCHEDULE_UNIX, "1785502800"]),
            PLAIN_ROOM,
        ),
        case(
            format!(
                "notified:claim:{COLON_ROOM}:{}",
                join(&[STREAM_ID, SCHEDULE_UNIX, NOTIFY_CATEGORY])
            ),
            "notified:claim:",
            join(&[STREAM_ID, SCHEDULE_UNIX, NOTIFY_CATEGORY]),
            COLON_ROOM,
        ),
    ]
}

#[test]
fn cache_keys_lose_the_room_and_keep_the_diagnostic_tail() {
    for Case {
        key,
        prefix,
        tail,
        room,
    } in claim_cases().into_iter().chain(schedule_cases())
    {
        let redacted = redact_cache_key(&key);
        assert!(!redacted.contains(room), "{redacted}");
        assert!(
            redacted.starts_with(&format!("{prefix}{PSEUDONYM_PREFIX}")),
            "{redacted}"
        );
        assert!(redacted.ends_with(&format!(":{tail}")), "{redacted}");
    }
}

#[test]
fn identifier_free_keys_are_unchanged() {
    let keys = [
        "alarm:channel_registry".to_owned(),
        "alarm:subscriber_cache_empty".to_owned(),
        "alarm:member_names".to_owned(),
        "alarm:dispatch:wakeup".to_owned(),
        "alarm:dispatch:wakeup:guard".to_owned(),
        format!("alarm:channel_subscribers:{CHANNEL_ID}"),
        format!("alarm:channel_subscribers:COMMUNITY:{CHANNEL_ID}"),
        format!("alarm:channel_subscribers_empty:SHORTS:{CHANNEL_ID}"),
        format!("notified:{STREAM_ID}"),
        format!("notified:chzzk:live:{CHANNEL_ID}"),
        format!("notified:integrated:{STREAM_ID}"),
        format!("notified:schedule:transition:{STREAM_ID}:{SCHEDULE_UNIX}:1785502800"),
        "hololive:members".to_owned(),
        "holodex:api".to_owned(),
        format!("member:name:{CHANNEL_ID}"),
        "lock:ingestion:runtime".to_owned(),
        "{alarm:twitch_logins}:tmp:1".to_owned(),
        String::new(),
    ];
    for key in keys {
        assert_eq!(redact_cache_key(&key), key);
    }
}

#[test]
fn canonical_room_keys_stay_readable() {
    let claim = format!(
        "notified:claim:{CANONICAL_ROOM}:{}",
        join(&[STREAM_ID, SCHEDULE_UNIX, NOTIFY_CATEGORY])
    );
    assert_eq!(redact_cache_key(&claim), claim);
}

#[test]
fn truncated_keys_fail_closed() {
    for key in [
        format!("notified:claim:{PLAIN_ROOM}"),
        format!("notified:claim:{PLAIN_ROOM}:{STREAM_ID}"),
        format!("notified:upcoming:event:{PLAIN_ROOM}:{CHANNEL_ID}"),
    ] {
        assert!(!redact_cache_key(&key).contains(PLAIN_ROOM), "{key}");
    }
}

#[test]
fn redacted_keys_correlate_with_room_tokens() {
    let tail = format!(":{}", join(&[STREAM_ID, SCHEDULE_UNIX, NOTIFY_CATEGORY]));
    let claim = format!("notified:claim:{PLAIN_ROOM}{tail}");
    let redacted = redact_cache_key(&claim);
    let token = redacted
        .strip_prefix("notified:claim:")
        .and_then(|rest| rest.strip_suffix(&tail))
        .expect("prefix and tail survive");
    assert_eq!(token, identifier_token(PLAIN_ROOM));
}
