use super::{AlarmKind, live_rooms_path, live_rooms_target, room_view_path, room_view_target};

#[test]
fn path_targets_round_trip_through_percent_encoding() {
    for id in ["18471234567890", "방 1/2?x=%", "UCabc_-.~"] {
        assert_eq!(room_view_target(&room_view_path(id)).as_deref(), Some(id));
        assert_eq!(live_rooms_target(&live_rooms_path(id)).as_deref(), Some(id));
    }
}

#[test]
fn path_targets_reject_empty_nested_and_foreign_paths() {
    for path in [
        "/internal/alarm/room//view",
        "/internal/alarm/room/a/b/view",
        "/internal/alarm/room/%FF/view",
        "/internal/alarm/channel/x/view",
        "/internal/alarm/room/x/live-rooms",
    ] {
        assert_eq!(room_view_target(path), None, "{path}");
        assert_eq!(live_rooms_target(path), None, "{path}");
    }
}

#[test]
fn alarm_kinds_travel_as_their_database_labels() {
    for kind in AlarmKind::ALL {
        let wire = serde_json::to_string(&kind).expect("encode kind");
        assert_eq!(wire, format!("\"{}\"", kind.into_str()));
        assert_eq!(kind.into_str().parse::<AlarmKind>(), Ok(kind));
    }
    assert!("live".parse::<AlarmKind>().is_err());
}
