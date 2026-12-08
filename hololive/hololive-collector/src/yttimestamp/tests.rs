use super::parse_published_at;

#[test]
fn published_times_are_rfc3339_instants_in_utc() {
    for (text, want) in [
        ("2026-04-10T10:11:12Z", "2026-04-10T10:11:12Z"),
        (" 2026-04-10T10:11:12+09:00 ", "2026-04-10T01:11:12Z"),
        ("2026-04-10T10:11:12.5-0330", "2026-04-10T13:41:12.5Z"),
    ] {
        let parsed = parse_published_at(text).expect(text);
        assert!(parsed.get().offset().is_utc(), "{text}");
        assert_eq!(parsed.to_string(), want, "{text}");
    }
}

#[test]
fn relative_or_malformed_texts_have_no_instant() {
    for text in [
        "",
        "1 hour ago",
        "2026-04-10",
        "2026-04-10T1:11:12Z",
        "&quot;2026-04-10T10:11:12Z&quot;",
    ] {
        assert_eq!(parse_published_at(text), None, "{text:?}");
    }
}
