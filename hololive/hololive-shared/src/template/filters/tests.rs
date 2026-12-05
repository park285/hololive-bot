use minijinja::ErrorKind;

use super::{displayline, mdescape, mdsafe, truncate, trustedlink};

#[test]
fn displayline_folds_line_breaks_and_tabs_and_drops_zero_width_spaces() {
    assert_eq!(
        displayline(" \u{200b}미\u{200b}코\r\nb\rc\nd\te \t"),
        "미코 b c d e"
    );
    assert_eq!(displayline("\u{3000}a\u{3000}"), "a");
    assert_eq!(displayline(""), "");
}

#[test]
fn truncate_counts_runes_after_a_byte_length_shortcut() {
    let korean = "가".repeat(30);
    assert_eq!(truncate(&korean, 64).expect("short"), korean);
    let exact = "가".repeat(64);
    assert_eq!(truncate(&exact, 64).expect("exact"), exact);
    let over = "나".repeat(65);
    assert_eq!(
        truncate(&over, 64).expect("over"),
        format!("{}...", "나".repeat(61))
    );
}

#[test]
fn truncate_omits_the_ellipsis_at_three_runes_or_less() {
    assert_eq!(truncate("abcd", 3).expect("three"), "abc");
    assert_eq!(truncate("abcde", 4).expect("four"), "a...");
    assert_eq!(truncate("a", 0).expect("zero"), "");
    assert_eq!(truncate("", 0).expect("empty"), "");
}

#[test]
fn truncate_rejects_a_negative_length() {
    let error = truncate("abc", -1).expect_err("negative");
    assert_eq!(error.kind(), ErrorKind::InvalidOperation);
}

#[test]
fn trustedlink_keeps_only_known_https_prefixes_without_markdown_breakers() {
    for trusted in [
        "https://youtu.be/abc",
        "https://www.youtube.com/watch?v=abc",
        "https://short.holoshi.com/l/x",
        "https://chzzk.naver.com/live/1",
    ] {
        assert_eq!(trustedlink(trusted), trusted);
    }
    for rejected in [
        "",
        "http://youtu.be/abc",
        "https://youtu.be/abc(1)",
        "https://youtu.be/a b",
        "https://youtu.be/a|b",
        "https://youtu.be/a\nb",
        "https://youtu.be/a\\b",
        "https://evil.example/https://youtu.be/",
    ] {
        assert_eq!(trustedlink(rejected), "", "{rejected:?}");
    }
}

#[test]
fn mdsafe_escapes_markdown_and_neutralizes_code_indents() {
    for (input, expected) in [
        ("*굵게* _x_ #t", "\\*굵게\\* \\_x\\_ \\#t"),
        ("1. 목록", "1\\. 목록"),
        ("    code", "&#32;   code"),
        ("\tcode", "&#9;code"),
        ("  \tcode", "&#32; \tcode"),
        ("   three", "   three"),
        ("    ", "    "),
        ("a\r\n    b\rc", "a\n&#32;   b\nc"),
        ("미\u{200b}코", "미코"),
    ] {
        assert_eq!(mdsafe(input), expected, "{input:?}");
    }
}

#[test]
fn mdescape_is_kakaoformat_markdown_escaping() {
    assert_eq!(mdescape("*!*"), "\\*!\\*");
    assert_eq!(mdescape("a\n    b"), "a\n    b");
}
