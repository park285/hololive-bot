use super::markdown_literal;

#[test]
fn markdown_literal_escapes_markdown_and_neutralizes_code_indents() {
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
        assert_eq!(markdown_literal(input), expected, "{input:?}");
    }
}
