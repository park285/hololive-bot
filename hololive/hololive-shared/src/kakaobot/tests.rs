use super::{Receipt, is_room, room_id};

#[test]
fn official_rooms_keep_the_kakao_prefix() {
    assert_eq!(room_id("group-1"), "kakao:group-1");
    assert!(is_room("kakao:group-1"));
    assert!(!is_room("group-1"));
}

#[test]
fn persisted_handoff_ids_keep_their_delivery_meaning() {
    let delivered = "kakao-official:delivered:hololive-alarm:abc";
    let absent = "kakao-official:absent:hololive-alarm:abc";
    assert_eq!(Receipt::parse(delivered), Some(Receipt::Delivered));
    assert_eq!(Receipt::parse(absent), Some(Receipt::BotNotInRoom));
    assert_eq!(Receipt::parse("hololive-alarm:abc"), None);
    assert_eq!(
        Receipt::Delivered.request_id("hololive-alarm:abc"),
        delivered
    );
    assert_eq!(
        Receipt::BotNotInRoom.request_id("hololive-alarm:abc"),
        absent
    );
}
