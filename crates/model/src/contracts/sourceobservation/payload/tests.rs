use super::{jsonb_text_size, marshal_payload_v1};
use crate::contracts::sourceobservation::ObservationError;
use std::assert_matches;

#[test]
fn small_payloads_skip_separator_counting() {
    assert_eq!(jsonb_text_size(r#"{"a":1,"b":[1,2]}"#), 17);
}

#[test]
fn large_payloads_count_one_space_per_separator_outside_strings() {
    let body = "x:,\\\"".repeat(200_000);
    let canonical = format!(r#"{{"a":"{body}","b":[1,2]}}"#);
    assert_eq!(jsonb_text_size(&canonical), canonical.len() + 4);
}

#[test]
fn jsonb_expansion_over_the_limit_is_too_large() {
    let fits = marshal_payload_v1(&vec![1_u8; 300_000]).map(|payload| payload.len());
    assert_eq!(fits, Ok(600_001));
    let expanded = marshal_payload_v1(&vec![1_u8; 400_000]);
    assert_matches!(
        expanded,
        Err(ObservationError::PayloadTooLarge(message)) if message.contains("JSONB text is 1200000 bytes"),
    );
}
