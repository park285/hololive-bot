use super::{essence, is_json};

#[test]
fn only_json_media_types_are_allowed() {
    for header in [
        "application/json",
        "Application/JSON; charset=utf-8",
        "\tAPPLICATION/json ; a=1; a=2",
        "application/json;",
    ] {
        assert!(is_json(header), "{header:?}");
    }
    for header in [
        "application/problem+json",
        "text/html",
        "application/json, text/html",
        "application /json",
        "application/json/x",
        "text/plain; type=application/json",
        "",
    ] {
        assert!(!is_json(header), "{header:?}");
    }
}

#[test]
fn essence_is_the_lowercase_type_and_subtype() {
    for (header, want) in [
        ("application/json", "application/json"),
        ("Application/JSON; charset=utf-8", "application/json"),
        ("application/json;", "application/json"),
        (" image/png ; q=1", "image/png"),
        ("application/problem+json", "application/problem+json"),
        ("image/jpeg; a=1; a=2", "image/jpeg"),
    ] {
        assert_eq!(essence(header).as_deref(), Some(want), "{header:?}");
    }
}

#[test]
fn headers_without_a_type_and_subtype_have_no_essence() {
    for header in [
        "",
        "application",
        "/json",
        "image/",
        "application /json",
        "application/json, text/html",
        "image/jpeg/x",
        "image/jpeg\tx",
    ] {
        assert_eq!(essence(header), None, "{header:?}");
    }
}
