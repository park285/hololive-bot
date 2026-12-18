use super::{hex, push_hex};

#[test]
fn hex_matches_lowercase_two_digit_format_for_every_byte() {
    for byte in 0..=u8::MAX {
        assert_eq!(hex(&[byte]), format!("{byte:02x}"));
    }
    assert_eq!(hex(&[0x01, 0x23, 0xcd, 0xef]), "0123cdef");
    assert_eq!(hex(&[]), "");
}

#[test]
fn push_hex_appends_after_existing_text() {
    let mut text = String::from("anon:");
    push_hex(&mut text, &[0x00, 0xab, 0xff]);
    assert_eq!(text, "anon:00abff");
}
