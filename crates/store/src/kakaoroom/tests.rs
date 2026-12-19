use iris_client::RoomSummary;

use super::Facts;

#[test]
fn open_chat_follows_link_or_open_room_type() {
    for (room_type, link, open) in [
        ("OM", "", true),
        ("od", "", true),
        (" OD ", "", true),
        ("MultiChat", "", false),
        ("DirectChat", "", false),
        ("", "", false),
        ("MultiChat", "12345", true),
        ("", " https://open.kakao.com/o/abc ", true),
        ("MultiChat", "   ", false),
    ] {
        let facts = Facts {
            room_id: "1".to_owned(),
            room_type: room_type.to_owned(),
            room_link_id: link.to_owned(),
        };
        assert_eq!(facts.open_chat(), open, "{room_type:?} {link:?}");
    }
}

#[test]
fn listed_rooms_prefer_a_positive_link_id_over_the_link_url() {
    let summary = |link_id: Option<i64>, link_url: Option<&str>| {
        let mut summary = RoomSummary::default();
        summary.chat_id = 42;
        summary.kind = Some(" OM ".to_owned());
        summary.link_id = link_id;
        summary.link_url = link_url.map(str::to_owned);
        summary
    };
    let facts = |room_type: &str, link: &str| Facts {
        room_id: "42".to_owned(),
        room_type: room_type.to_owned(),
        room_link_id: link.to_owned(),
    };
    assert_eq!(
        Facts::from_summary(&summary(Some(7), Some("u"))),
        facts("OM", "7")
    );
    assert_eq!(
        Facts::from_summary(&summary(Some(0), Some(" u "))),
        facts("OM", "u")
    );
    assert_eq!(Facts::from_summary(&summary(None, None)), facts("OM", ""));
}

#[test]
fn observed_facts_are_trimmed() {
    assert_eq!(
        Facts::new(" 1 ", " OM ", " 9 "),
        Facts {
            room_id: "1".to_owned(),
            room_type: "OM".to_owned(),
            room_link_id: "9".to_owned(),
        }
    );
}
