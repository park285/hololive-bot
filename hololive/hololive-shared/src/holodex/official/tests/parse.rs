use time::macros::datetime;

use super::super::decode::{thumbnail, video};
use super::super::{Config, Stream, goparse, mediatype, window};
use crate::rfc3339::{Timestamp, format};

#[test]
fn video_urls_resolve_like_go_url_parse() {
    let long = "a".repeat(128);
    let too_long = "a".repeat(129);
    let accepted = [
        ("https://www.youtube.com/watch?v=abc", "abc"),
        (" https://WWW.YouTube.com/watch?v=abc ", "abc"),
        ("HTTPS://youtube.com/watch?v=abc", "abc"),
        ("https://www.youtube.com:8443/watch?v=abc", "abc"),
        ("https://www.youtube.com/w%61tch?v=abc", "abc"),
        ("https://www.youtube.com/watch?v=a&v=b", "a"),
        ("https://www.youtube.com/watch?v=%61b", "ab"),
        ("https://www.youtube.com/watch?v=+ab+", "ab"),
        ("https://user@www.youtube.com/watch?v=ab", "ab"),
        ("https://www.youtube.com/watch?v=ab#frag", "ab"),
    ];
    for (raw, id) in accepted {
        let link = format!("https://www.youtube.com/watch?v={id}");
        assert_eq!(video(raw), Some((id.to_owned(), link)), "{raw}");
    }
    let long_url = format!("https://www.youtube.com/watch?v={long}");
    assert_eq!(video(&long_url).map(|(id, _)| id), Some(long));
    let rejected = [
        "https://www.youtube.com/watch/?v=abc",
        "https://www.youtube.com/watch?v=a;b",
        "https://www.youtube.com/watch?x=1;v=ab",
        "https://m.youtube.com/watch?v=ab",
        "https://www.youtube.com/watch?v=",
        "https://www.youtube.com/watch?v=a.b",
        "http://www.youtube.com/watch?v=ab",
        "https://www.youtube.com./watch?v=ab",
        "https://www.youtube.com/watch?V=ab",
        "https://www.youtube.com/watch?v=ab%zz",
        "https://[::1]/watch?v=ab",
    ];
    for raw in rejected
        .into_iter()
        .chain([format!("https://www.youtube.com/watch?v={too_long}").as_str()])
    {
        assert_eq!(video(raw), None, "{raw}");
    }
}

#[test]
fn thumbnails_keep_the_trimmed_https_value_like_go() {
    let fallback = "https://img.youtube.com/vi/vid/maxresdefault.jpg";
    let cases = [
        ("", fallback, false),
        (
            " https://cdn.example/a.jpg ",
            "https://cdn.example/a.jpg",
            true,
        ),
        ("http://cdn.example/a.jpg", fallback, false),
        ("https://user@cdn/a", fallback, false),
        ("https:///a", fallback, false),
        ("HTTPS://cdn/a", "HTTPS://cdn/a", true),
        ("https://cdn:99/a?x#y", "https://cdn:99/a?x#y", true),
        ("//cdn/a", fallback, false),
        ("https://cdn/%zz", fallback, false),
        ("https://cdn/a b", "https://cdn/a b", true),
    ];
    for (raw, want, provided) in cases {
        assert_eq!(
            thumbnail(raw, "vid"),
            (want.to_owned(), provided),
            "{raw:?}"
        );
    }
}

#[test]
fn schedule_datetimes_parse_in_jst_like_go_time_parse() {
    let accepted = [
        ("2026/12/31 23:59:58", "2026-12-31T23:59:58+09:00"),
        (" 2026/12/31 9:05:07 ", "2026-12-31T09:05:07+09:00"),
        ("2026/12/31 09:05:07.5", "2026-12-31T09:05:07.5+09:00"),
        ("2026/12/31 09:05:07,25", "2026-12-31T09:05:07.25+09:00"),
        ("2026/12/31  10:00:00", "2026-12-31T10:00:00+09:00"),
        ("2024/02/29 00:00:00", "2024-02-29T00:00:00+09:00"),
    ];
    for (text, want) in accepted {
        assert_eq!(
            goparse::jst(text).map(format).as_deref(),
            Some(want),
            "{text:?}"
        );
    }
    let rejected = [
        "2026/02/30 10:00:00",
        "2026/2/03 10:00:00",
        "2026/12/31 24:00:00",
        "26/12/31 10:00:00",
        "2026/12/31 10:00",
        "2026/12/31 10:00:60",
        "2026/12/31 10:00:00Z",
        "2026/12/31T10:00:00",
        "+2026/12/31 10:00:00",
        "2026/12/31 10:0:00",
        "2026/12/31 010:00:00",
        "2026/12/31 10:00:00.",
    ];
    for text in rejected {
        assert_eq!(goparse::jst(text), None, "{text:?}");
    }
}

type MediaCase = (&'static str, Result<&'static str, &'static str>);

#[test]
fn content_types_follow_go_mime_parse_media_type() {
    let cases: [MediaCase; 15] = [
        ("", Err("mime: no media type")),
        ("application/json", Ok("application/json")),
        ("Application/JSON", Ok("application/json")),
        ("application/json; charset=utf-8", Ok("application/json")),
        ("application/json;charset=utf-8", Ok("application/json")),
        (
            "application/json; charset",
            Err("mime: invalid media parameter"),
        ),
        ("application/json;", Ok("application/json")),
        (" application/json ", Ok("application/json")),
        (
            "application/json; a=b; a=c",
            Err("mime: duplicate parameter name"),
        ),
        (
            "application/json; charset=\"utf-8\"",
            Ok("application/json"),
        ),
        ("application/problem+json", Ok("application/problem+json")),
        (
            "application/json, text/html",
            Err("mime: unexpected content after media subtype"),
        ),
        ("text/html", Ok("text/html")),
        ("application/json; =x", Err("mime: invalid media parameter")),
        (
            "application /json",
            Err("mime: expected slash after first token"),
        ),
    ];
    for (header, want) in cases {
        assert_eq!(
            mediatype::parse(header).as_deref(),
            want.map(str::to_owned).as_deref(),
            "{header:?}"
        );
    }
}

fn scheduled(id: &str, at: time::OffsetDateTime) -> Stream {
    Stream {
        id: id.to_owned(),
        title: String::new(),
        channel_id: String::new(),
        channel_name: String::new(),
        status: "upcoming".to_owned(),
        start_scheduled: Timestamp::new(at),
        start_actual: None,
        duration: None,
        thumbnail: String::new(),
        link: String::new(),
        topic_id: None,
        viewer_count: None,
        channel: None,
    }
}

#[test]
fn schedule_window_drops_past_and_late_rows_and_sorts_by_start() {
    let now = datetime!(2026-08-13 10:00:00 +9);
    let streams = vec![
        scheduled("beyond", datetime!(2026-08-13 13:00:01 +9)),
        scheduled("edge", datetime!(2026-08-13 13:00:00 +9)),
        scheduled("within", datetime!(2026-08-13 11:00:00 +9)),
        scheduled("past", datetime!(2026-08-13 09:59:59 +9)),
        scheduled("now", now),
        Stream {
            status: "live".to_owned(),
            ..scheduled("live", now)
        },
        Stream {
            start_scheduled: None,
            ..scheduled("unscheduled", now)
        },
    ];

    let ids = |streams: Vec<Stream>| {
        streams
            .into_iter()
            .map(|stream| stream.id)
            .collect::<Vec<_>>()
    };
    assert_eq!(
        ids(window(streams.clone(), 3, now)),
        ["now", "within", "edge", "unscheduled"]
    );
    assert_eq!(
        ids(window(streams, 0, now)),
        ["now", "within", "edge", "beyond", "unscheduled"]
    );
}

#[test]
fn config_falls_back_to_go_defaults_for_blank_and_zero_values() {
    let defaults = Config::default();
    assert_eq!(defaults.base_url, "https://schedule.hololive.tv");
    assert_eq!(defaults.timeout, std::time::Duration::from_secs(15));
    assert_eq!(defaults.page_cache_ttl, std::time::Duration::from_secs(15));
    assert_eq!(defaults.max_response_body_bytes, 2 << 20);
    let blank = Config {
        base_url: "  ".to_owned(),
        timeout: std::time::Duration::ZERO,
        page_cache_ttl: std::time::Duration::ZERO,
        max_response_body_bytes: 0,
    };
    assert_eq!(blank.normalized(), defaults);
    let injected = Config {
        base_url: "https://schedule.injected.example".to_owned(),
        timeout: std::time::Duration::from_secs(5),
        page_cache_ttl: std::time::Duration::from_secs(1),
        max_response_body_bytes: 2048,
    };
    assert_eq!(injected.clone().normalized(), injected);
}
