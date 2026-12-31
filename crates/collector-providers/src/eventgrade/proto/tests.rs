use hololive_model::contracts::eventgrade::Score;
use hololive_shared::rfc3339::Timestamp;

use super::{
    ProtoError, encode_string_field, encode_varint, grade_observation,
    parse_event_catalog_snapshot, parse_grade_rows, validate_grade_rows,
};
use crate::eventgrade::wire::{WireChapter, WireRank};

pub fn integer(tag: u32, value: u64) -> Vec<u8> {
    let mut out = Vec::new();
    encode_varint(u64::from(tag) << 3, &mut out);
    encode_varint(value, &mut out);
    out
}

pub fn message(tag: u32, payload: &[u8]) -> Vec<u8> {
    encode_string_field(tag, payload)
}

pub fn text(tag: u32, value: &str) -> Vec<u8> {
    encode_string_field(tag, value.as_bytes())
}

pub fn concat(parts: &[&[u8]]) -> Vec<u8> {
    let mut out = Vec::new();
    for part in parts {
        out.extend_from_slice(part);
    }
    out
}

pub fn chapter_of(id: &str, end: u64) -> Vec<u8> {
    message(4, &concat(&[&text(1, id), &integer(4, end)]))
}

pub fn event_of(id: &str, chapters: &[Vec<u8>]) -> Vec<u8> {
    let mut marathon = integer(3, 300);
    for chapter in chapters {
        marathon.extend_from_slice(chapter);
    }
    message(
        1,
        &concat(&[
            &text(1, id),
            &integer(2, 1),
            &integer(4, 100),
            &integer(5, 200),
            &message(14, &marathon),
        ]),
    )
}

#[test]
fn event_catalog_binds_relay_chapter_schedule_and_accepts_regional_dynamic_grade_ranks() {
    let chapter = concat(&[
        &text(1, "chapter_1"),
        &integer(4, 1_760_003_600),
        &integer(15, 1_760_007_200),
    ]);
    let marathon = concat(&[&integer(3, 1_760_007_200), &message(4, &chapter)]);
    let event = concat(&[
        &text(1, "event_1"),
        &integer(2, 2),
        &integer(4, 1_760_000_000),
        &integer(5, 1_760_003_600),
        &message(14, &marathon),
    ]);
    let snapshot = parse_event_catalog_snapshot(&message(1, &event)).expect("catalog");
    assert_eq!(
        snapshot.chapters,
        vec![WireChapter {
            event_id: "event_1".to_owned(),
            chapter_id: "chapter_1".to_owned(),
            event_type: "relay".to_owned(),
            starts_at: "2025-10-09T08:53:20Z".parse().expect("starts_at"),
            ends_at: "2025-10-09T09:53:20Z".parse().expect("ends_at"),
            event_ends_at: "2025-10-09T09:53:20Z".parse().expect("event_ends_at"),
            reveals_at: "2025-10-09T10:53:20Z".parse().expect("reveals_at"),
        }]
    );

    let rank = |pos: u64, score: u64| message(4, &concat(&[&integer(1, pos), &integer(2, score)]));
    let mut rows = parse_grade_rows(&message(
        1,
        &concat(&[&rank(10_000, 20), &rank(1_000, 100), &rank(5_000, 70)]),
    ))
    .expect("grades");
    validate_grade_rows(&mut rows).expect("valid");
    assert_eq!(
        rows,
        vec![
            WireRank {
                rank: 1_000,
                score: Some(Score(100))
            },
            WireRank {
                rank: 5_000,
                score: Some(Score(70))
            },
            WireRank {
                rank: 10_000,
                score: Some(Score(20))
            },
        ]
    );
    let mut dup = rows.clone();
    dup.push(rows[1].clone());
    assert_eq!(validate_grade_rows(&mut dup), Err(ProtoError::GradeCutoffs));
    let mut non_monotonic = vec![
        WireRank {
            rank: 500,
            score: Some(Score(10)),
        },
        WireRank {
            rank: 1_000,
            score: Some(Score(20)),
        },
    ];
    assert_eq!(
        validate_grade_rows(&mut non_monotonic),
        Err(ProtoError::GradeCutoffs)
    );

    let no_start_chapter = message(4, &concat(&[&text(1, "without_start"), &integer(4, 200)]));
    let no_start = concat(&[
        &text(1, "event_without_start"),
        &integer(2, 1),
        &integer(5, 200),
        &message(14, &concat(&[&integer(3, 300), &no_start_chapter])),
    ]);
    assert_eq!(
        parse_event_catalog_snapshot(&message(1, &no_start))
            .expect("no start")
            .chapters,
        Vec::new()
    );
}

#[test]
fn consumed_protobuf_fields_reject_wrong_wire_type_including_fixed_width_bytes() {
    let fixed32 = |tag: u32| {
        let mut out = Vec::new();
        encode_varint((u64::from(tag) << 3) | 5, &mut out);
        out.extend_from_slice(&[0u8; 4]);
        out
    };
    let bad_catalogs = [
        fixed32(1),
        message(1, &integer(1, 1)),
        message(1, &text(2, "wrong")),
        message(1, &text(4, "wrong")),
        message(1, &text(5, "wrong")),
        message(1, &integer(14, 0)),
        message(1, &message(14, &text(3, "wrong"))),
        message(1, &message(14, &fixed32(4))),
        message(1, &message(14, &text(5, "wrong"))),
        event_of("e", &[message(4, &integer(1, 0))]),
        event_of("e", &[message(4, &text(4, "wrong"))]),
        event_of("e", &[message(4, &text(15, "wrong"))]),
    ];
    for proto in bad_catalogs {
        assert_eq!(
            parse_event_catalog_snapshot(&proto).err(),
            Some(ProtoError::Type)
        );
    }
    let bad_grades = [
        fixed32(1),
        message(1, &fixed32(4)),
        message(1, &message(4, &text(1, "wrong"))),
        message(
            1,
            &message(4, &concat(&[&integer(1, 100), &text(2, "wrong")])),
        ),
    ];
    for proto in bad_grades {
        assert_eq!(parse_grade_rows(&proto).err(), Some(ProtoError::Type));
    }
}

#[test]
fn protobuf_record_and_field_budgets_are_enforced_before_parsing_child_records() {
    let repeat = |field: &[u8], count: usize| field.repeat(count);
    assert_eq!(
        parse_event_catalog_snapshot(&repeat(&message(1, b""), 129)).err(),
        Some(ProtoError::Limit)
    );
    let many_chapters = repeat(&chapter_of("c", 200), 129);
    assert_eq!(
        parse_event_catalog_snapshot(&event_of("e", &[many_chapters])).err(),
        Some(ProtoError::Limit)
    );
    assert_eq!(
        parse_grade_rows(&message(1, &repeat(&message(4, b""), 33))).err(),
        Some(ProtoError::Limit)
    );
    assert_eq!(
        parse_grade_rows(&repeat(&integer(99, 0), 1025)).err(),
        Some(ProtoError::Limit)
    );
    let grade_proto = message(1, &message(4, &integer(1, 1000)));
    assert_eq!(
        parse_grade_rows(&concat(&[&grade_proto, &grade_proto])).err(),
        Some(ProtoError::Duplicate)
    );
}

#[test]
fn grade_observation_respects_sub_millisecond_final_thresholds() {
    let exact: Timestamp = "2026-11-20T00:00:00Z".parse().expect("exact");
    let boundary_ms =
        i64::try_from(exact.get().unix_timestamp_nanos() / 1_000_000).expect("boundary ms");
    let (_, _, is_final) = grade_observation(boundary_ms, boundary_ms, exact).expect("exact");
    assert!(is_final);
    let sub_ms: Timestamp = "2026-11-20T00:00:00.000001Z".parse().expect("sub_ms");
    let (_, _, is_final) = grade_observation(boundary_ms, boundary_ms + 1, sub_ms).expect("sub_ms");
    assert!(!is_final);
}

#[test]
fn events_without_marathon_data_are_skipped_before_their_schedule_is_read() {
    let year_10000_ms = 253_402_300_800_000;
    let permanent = message(
        1,
        &concat(&[
            &text(1, "permanent"),
            &integer(2, 9),
            &integer(4, 100),
            &integer(5, year_10000_ms),
        ]),
    );
    let snapshot = parse_event_catalog_snapshot(&concat(&[
        &permanent,
        &event_of("e", &[chapter_of("c", 200)]),
    ]))
    .expect("catalog");
    let chapter_ids: Vec<&str> = snapshot
        .chapters
        .iter()
        .map(|chapter| chapter.chapter_id.as_str())
        .collect();
    assert_eq!(chapter_ids, ["c"]);

    let unbounded_marathon = message(
        1,
        &concat(&[
            &text(1, "e"),
            &integer(2, 1),
            &integer(4, 100),
            &integer(5, year_10000_ms),
            &message(14, &concat(&[&integer(3, 300), &chapter_of("c", 200)])),
        ]),
    );
    assert_eq!(
        parse_event_catalog_snapshot(&unbounded_marathon).err(),
        Some(ProtoError::Timestamp)
    );
}
