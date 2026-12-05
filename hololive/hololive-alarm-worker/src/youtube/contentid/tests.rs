use hololive_shared::contracts::youtube::OutboxKind::{
    self, CommunityPost, LiveStream, NewShort, NewVideo,
};

use super::LogicalKey;

type Expected = Result<(&'static str, &'static str, &'static str), &'static str>;
type Vector = (
    OutboxKind,
    &'static str,
    &'static str,
    &'static str,
    Expected,
);

const GO_VECTORS: [Vector; 26] = [
    (
        NewShort,
        "abc",
        "{\"canonical_post_id\":\"short:abc\"}",
        " room ",
        Ok(("short:abc", "room", "8c7a8b1bccbecb8dc08c2570cce5fc39")),
    ),
    (
        NewShort,
        "short:abc",
        "{\"canonical_post_id\":\"abc\"}",
        "r",
        Ok(("short:abc", "r", "ac4304d9351ec265bfd84f494691217f")),
    ),
    (
        NewShort,
        "abc",
        "{\"canonical_post_id\":\"xyz\"}",
        "r",
        Err("canonical youtube content id: payload identity mismatch"),
    ),
    (
        NewShort,
        "abc",
        "  ",
        "r",
        Err("canonical youtube content id: payload is empty"),
    ),
    (
        NewShort,
        "abc",
        "[1]",
        "r",
        Err("canonical youtube content id: payload is invalid"),
    ),
    (
        NewShort,
        "abc",
        "null",
        "r",
        Err("canonical youtube content id: short video id is empty"),
    ),
    (
        NewShort,
        "abc",
        "{\"canonical_post_id\":null}",
        "r",
        Err("canonical youtube content id: short video id is empty"),
    ),
    (
        NewShort,
        "abc",
        "{\"post_id\":5,\"canonical_post_id\":\"abc\"}",
        "r",
        Err("canonical youtube content id: payload is invalid"),
    ),
    (
        NewShort,
        "abc",
        "{\"Canonical_Post_ID\":\"abc\"}",
        "r",
        Err("canonical youtube content id: short video id is empty"),
    ),
    (
        NewShort,
        "community:abc",
        "{\"canonical_post_id\":\"abc\"}",
        "r",
        Err("canonical youtube content id: short video id prefix mismatch"),
    ),
    (
        NewShort,
        "short: ",
        "{\"canonical_post_id\":\"abc\"}",
        "r",
        Err("canonical youtube content id: short video id is empty"),
    ),
    (
        NewShort,
        "short:short:x",
        "{\"canonical_post_id\":\"x\"}",
        "r",
        Err("canonical youtube content id: short video id prefix mismatch"),
    ),
    (
        CommunityPost,
        "https://www.youtube.com/post/Ugkx123?x=1",
        "{\"canonical_post_id\":\"community:Ugkx123\"}",
        "r",
        Ok(("community:Ugkx123", "r", "5b527d52f082471f22165cde4a2da8ea")),
    ),
    (
        CommunityPost,
        "https:\\/\\/www.youtube.com\\/post\\/Ugkx9",
        "{\"canonical_post_id\":\"Ugkx9\"}",
        "r",
        Ok(("community:Ugkx9", "r", "521eb2c39e0caae8111eebf04da09ff2")),
    ),
    (
        CommunityPost,
        "post/",
        "{\"canonical_post_id\":\"post/\"}",
        "r",
        Ok(("community:post/", "r", "0d6a067c8bc33bf1600f0ccf862bce1c")),
    ),
    (
        CommunityPost,
        "a/post//post/Z#q",
        "{\"canonical_post_id\":\"Z\"}",
        "r",
        Ok(("community:Z", "r", "6f9f309f0cc204342c8fca569734e06a")),
    ),
    (
        CommunityPost,
        "xpost/Q",
        "{\"canonical_post_id\":\"xpost/Q\"}",
        "r",
        Ok(("community:xpost/Q", "r", "390bd1ca370789b27585c61c3474e900")),
    ),
    (
        CommunityPost,
        "short:x",
        "{\"canonical_post_id\":\"x\"}",
        "r",
        Err("canonical youtube content id: community post id prefix mismatch"),
    ),
    (
        CommunityPost,
        "community:short:x",
        "{\"canonical_post_id\":\"x\"}",
        "r",
        Err("canonical youtube content id: community post id prefix mismatch"),
    ),
    (
        CommunityPost,
        "community: post/ ab ",
        "{\"canonical_post_id\":\"ab\"}",
        "r",
        Ok(("community:ab", "r", "c51f62e4c1e1d82106904f1ab9d279eb")),
    ),
    (
        LiveStream,
        " vid ",
        "",
        " r ",
        Ok(("vid", "r", "f32500fcc3130a11262bf800c01e443a")),
    ),
    (
        NewVideo,
        "vvvvvvvvvvvvvvvvvvvvvvvvvvvvvvvvvvvvvvvvvvvvvvvvvvv",
        "",
        "r",
        Err("canonical youtube content id: logical id is too long"),
    ),
    (
        NewVideo,
        "v",
        "",
        "rrrrrrrrrrrrrrrrrrrrrrrrrrrrrrrrrrrrrrrrrrrrrrrrrrrrrrrrrrrrrrrrrrrrrrrrrrrrrrrrrrrrrrrrrrrrrrrrrrrrr",
        Err("canonical youtube content id: room id is too long"),
    ),
    (
        NewVideo,
        "  ",
        "",
        "r",
        Err("canonical youtube content id: logical id is empty"),
    ),
    (
        NewVideo,
        "v",
        "",
        "  ",
        Err("canonical youtube content id: room id is empty"),
    ),
    (
        NewVideo,
        "영상",
        "",
        "방",
        Ok(("영상", "방", "db10f82e3ec541b616bfbe71cb254374")),
    ),
];

#[test]
fn delivery_keys_match_the_go_canonicalization_vectors() {
    for (kind, content_id, payload, room_id, expected) in GO_VECTORS {
        let actual = LogicalKey::for_delivery(kind, content_id, payload, room_id)
            .map(|key| {
                assert_eq!(key.kind, kind);
                (key.logical_id.clone(), key.room_id.clone(), key.hash())
            })
            .map_err(|error| error.to_string());
        let expected = expected
            .map(|(logical, room, hash)| (logical.to_owned(), room.to_owned(), hash.to_owned()))
            .map_err(str::to_owned);
        assert_eq!(
            actual, expected,
            "{kind} {content_id:?} {payload:?} {room_id:?}"
        );
    }
}

#[test]
fn kinds_order_like_their_labels() {
    let mut by_label = OutboxKind::ALL.to_vec();
    by_label.sort_by_key(|kind| kind.label());
    let mut by_kind = OutboxKind::ALL.to_vec();
    by_kind.sort();
    assert_eq!(by_kind, by_label);
    assert!(
        OutboxKind::ALL
            .iter()
            .all(|kind| OutboxKind::parse(kind.label()) == Some(*kind))
    );
}
