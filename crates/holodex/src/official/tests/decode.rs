use hololive_store::member::{Member, Roster};
use std::assert_matches;

use super::super::decode::{Decoded, decode};
use super::super::{Error, Reason};

fn roster(members: &[(&str, &str)]) -> Roster {
    Roster::new(
        members
            .iter()
            .enumerate()
            .map(|(index, (name, channel_id))| Member {
                id: i32::try_from(index).expect("id") + 1,
                name: (*name).to_owned(),
                channel_id: (*channel_id).to_owned(),
                ..Member::default()
            })
            .collect(),
    )
}

type Summary = (Vec<String>, [u64; 4], Reason);

fn decoded(body: &str) -> Decoded {
    decode(body.as_bytes(), &Roster::default())
}

fn summary(body: &str) -> Summary {
    let (streams, rows) = decoded(body);
    let counts = [rows.valid, rows.invalid, rows.unmapped, rows.duplicate];
    match streams {
        Ok(streams) => (
            streams
                .iter()
                .map(|stream| format!("{}|{}|{}", stream.id, stream.title, stream.channel_name))
                .collect(),
            counts,
            Reason::of_count(streams.len()),
        ),
        Err(error) => (Vec::new(), counts, error.reason()),
    }
}

const OK_ROW: &str = r#"{"datetime":"2026/12/31 20:00:00","url":"https://www.youtube.com/watch?v=ok","name":"Good"}"#;

fn with_second(row: &str) -> String {
    format!(r#"{{"dateGroupList":[{{"videoList":[{OK_ROW},{row}]}}]}}"#)
}

#[test]
fn group2_rows_map_to_upcoming_streams_with_resolved_channels() {
    let body = r#"{"dateGroupList":[{"videoList":[
        {"datetime":"2026/12/31 23:59:58","isLive":false,"url":"https://www.youtube.com/watch?v=video_one&feature=share","thumbnail":"https://cdn.example/one.jpg","title":"Provider title","name":"Member One","talent":{"name":"Member One"},"unknown":{"accepted":true}},
        {"datetime":"2027/01/01 00:01:02","isLive":true,"url":"https://youtube.com/watch?v=video_two","thumbnail":"http://invalid.example/two.jpg","title":"","name":"","talent":{"name":"Member Two"},"collaboTalents":[{"name":"Member One"}]}
    ]}]}"#;
    let members = roster(&[("Member One", "channel-1"), ("Member Two", "channel-2")]);

    let (streams, rows) = decode(body.as_bytes(), &members);

    let streams = streams.expect("decode");
    assert_eq!((rows.valid, rows.invalid), (2, 0));
    assert_eq!(
        serde_json::to_string(&streams).expect("encode"),
        r#"[{"id":"video_one","title":"Provider title","channel_id":"channel-1","channel_name":"Member One","status":"upcoming","start_scheduled":"2026-12-31T23:59:58+09:00","thumbnail":"https://cdn.example/one.jpg","link":"https://www.youtube.com/watch?v=video_one","is_premiere":false},{"id":"video_two","title":"Member Two","channel_id":"channel-2","channel_name":"Member Two","status":"upcoming","start_scheduled":"2027-01-01T00:01:02+09:00","thumbnail":"https://img.youtube.com/vi/video_two/maxresdefault.jpg","link":"https://www.youtube.com/watch?v=video_two","is_premiere":false}]"#
    );
}

#[test]
fn mapped_streams_encode_exactly_like_go_domain_streams() {
    let (streams, _) = decoded(
        r#"{"dateGroupList":[{"videoList":[{"datetime":"2026/12/31 20:00:00","url":"https://www.youtube.com/watch?v=json","name":" Member ","thumbnail":"https://cdn/x.jpg"}]}]}"#,
    );

    assert_eq!(
        serde_json::to_string(&streams.expect("decode")).expect("encode"),
        r#"[{"id":"json","title":"Member","channel_id":"","channel_name":"Member","status":"upcoming","start_scheduled":"2026-12-31T20:00:00+09:00","thumbnail":"https://cdn/x.jpg","link":"https://www.youtube.com/watch?v=json","is_premiere":false}]"#
    );
}

#[test]
fn invalid_rows_are_skipped_and_counted_like_go() {
    let good = vec!["ok|Good|Good".to_owned()];
    for row in [
        r#"{"datetime":"2026/12/31 20:00:00","url":"https://www.youtube.com/watch?v=x","Name":"B"}"#,
        r#"{"datetime":"2026/12/31 20:00:00","url":"https://www.youtube.com/watch?v=x","name":null,"talent":null,"title":null}"#,
        r#"{"datetime":"2026/12/31 20:00:00","url":"https://www.youtube.com/watch?v=x","name":"B","isLive":"yes"}"#,
        r#"{"datetime":"2026/12/31 20:00:00","url":"https://www.youtube.com/watch?v=x","name":"B","talent":"str"}"#,
        r#"{"datetime":"bad","url":"https://www.youtube.com/watch?v=invalid","name":"Bad"}"#,
    ] {
        assert_eq!(
            summary(&with_second(row)),
            (good.clone(), [0, 1, 1, 0], Reason::Matched),
            "{row}"
        );
    }
    assert_eq!(
        summary(&with_second(r#"null,7,"s",[]"#)),
        (good, [0, 4, 1, 0], Reason::Matched)
    );
}

#[test]
fn a_page_without_any_valid_row_is_a_schema_failure() {
    let (streams, rows) = decoded(
        r#"{"dateGroupList":[{"videoList":[{"datetime":"bad","url":"https://example.com/not-youtube","name":"Bad"}]}]}"#,
    );

    let error = streams.expect_err("no valid rows");
    assert_matches!(error, Error::NoValidRows { invalid_rows: 1 });
    assert_eq!(error.reason(), Reason::Schema);
    assert_eq!(rows.invalid, 1);
    assert_eq!(
        error.to_string(),
        "official schedule API returned no valid video rows (invalid rows: 1)"
    );
}

#[test]
fn duplicate_videos_merge_provider_title_and_thumbnail() {
    let (streams, rows) = decoded(
        r#"{"dateGroupList":[{"videoList":[
            {"datetime":"2026/12/31 20:00:00","url":"https://www.youtube.com/watch?v=duplicate","name":"Member","title":"","thumbnail":""},
            {"datetime":"2026/12/31 20:01:00","url":"https://www.youtube.com/watch?v=duplicate&feature=share","name":"Member","title":"Provider title","thumbnail":"https://cdn.example/provider.jpg"}
        ]}]}"#,
    );

    let streams = streams.expect("decode");
    assert_eq!(rows.duplicate, 1);
    assert_eq!(streams.len(), 1);
    assert_eq!(streams[0].title, "Provider title");
    assert_eq!(streams[0].thumbnail, "https://cdn.example/provider.jpg");
    assert_eq!(
        streams[0]
            .start_scheduled
            .map(hololive_shared::rfc3339::Timestamp::get),
        "2026-12-31T20:00:00+09:00"
            .parse::<hololive_shared::rfc3339::Timestamp>()
            .ok()
            .map(hololive_shared::rfc3339::Timestamp::get)
    );
}

#[test]
fn page_structure_failures_carry_go_reasons() {
    let duplicate_row = with_second(
        r#"{"datetime":"2026/12/31 20:00:00","url":"https://www.youtube.com/watch?v=dup","name":"A","name":"B"}"#,
    );
    let mut invalid_utf8 = with_second(r#"{"name":"X"}"#).into_bytes();
    let marker = invalid_utf8
        .iter()
        .rposition(|&byte| byte == b'X')
        .expect("marker");
    invalid_utf8[marker] = 0xff;
    let cases = [
        (duplicate_row.as_str(), Reason::Decode),
        (r#"{"dateGroupList":[null]}"#, Reason::Schema),
        (r#"{"dateGroupList":[7]}"#, Reason::Schema),
        (
            r#"{"dateGroupList":[{"videoList":[]}], "dateGroupList":[]}"#,
            Reason::Decode,
        ),
        (
            r#"{"dateGroupList":[{"videoList":[], "videoList":[]}]}"#,
            Reason::Decode,
        ),
        (r#"{"DateGroupList":[]}"#, Reason::Schema),
        (r#"  {"dateGroupList":[]}  "#, Reason::Empty),
        ("", Reason::Decode),
        ("{", Reason::Decode),
        ("{}", Reason::Schema),
        ("[]", Reason::Schema),
        (r#"{"dateGroupList":null}"#, Reason::Schema),
        (r#"{"dateGroupList":{}}"#, Reason::Schema),
        (r#"{"dateGroupList":[{}]}"#, Reason::Schema),
        (r#"{"dateGroupList":[{"videoList":{}}]}"#, Reason::Schema),
        (r#"{"dateGroupList":[{"videoList":null}]}"#, Reason::Schema),
        (r#"{"dateGroupList":[]} x"#, Reason::Decode),
    ];
    for (body, reason) in cases {
        assert_eq!(summary(body).2, reason, "{body:?}");
    }
    let (streams, _) = decode(&invalid_utf8, &Roster::default());
    assert_eq!(streams.expect_err("utf8").reason(), Reason::Decode);
}
