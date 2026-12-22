use super::{PSEUDONYM_PREFIX, UNKNOWN_TOKEN, identifier_token, is_canonical_room_id, pseudonym};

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
