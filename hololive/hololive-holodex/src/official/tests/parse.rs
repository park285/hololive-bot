use hololive_shared::rfc3339::Timestamp;
use time::macros::datetime;

use super::super::decode::{thumbnail, video};
use super::super::{Config, Stream, scheduled_at, window};

#[test]
fn watch_urls_name_their_video() {
    let accepted = [
        ("https://www.youtube.com/watch?v=abc", "abc"),
        (" https://WWW.YouTube.com/watch?v=abc ", "abc"),
        ("https://youtube.com/watch?v=abc&feature=share", "abc"),
        ("https://www.youtube.com/watch?v=a&v=b", "a"),
        ("https://www.youtube.com/watch?v=%61b", "ab"),
        ("https://www.youtube.com/watch?v=ab#frag", "ab"),
    ];
    for (raw, id) in accepted {
        let link = format!("https://www.youtube.com/watch?v={id}");
        assert_eq!(video(raw), Some((id.to_owned(), link)), "{raw}");
    }
    let long = "a".repeat(128);
    let long_url = format!("https://www.youtube.com/watch?v={long}");
    assert_eq!(video(&long_url).map(|(id, _)| id), Some(long));
    let too_long = format!("https://www.youtube.com/watch?v={}", "a".repeat(129));
    for raw in [
        "https://www.youtube.com/watch/?v=abc",
        "https://m.youtube.com/watch?v=ab",
        "https://www.youtube.com/watch?v=",
        "https://www.youtube.com/watch?v=a.b",
        "http://www.youtube.com/watch?v=ab",
        "https://www.youtube.com/watch?V=ab",
        "https://[::1]/watch?v=ab",
        "www.youtube.com/watch?v=ab",
        too_long.as_str(),
    ] {
        assert_eq!(video(raw), None, "{raw}");
    }
}

#[test]
fn thumbnails_keep_the_provider_https_url_or_fall_back() {
    let fallback = "https://img.youtube.com/vi/vid/maxresdefault.jpg";
    let cases = [
        ("", fallback, false),
        (
            " https://cdn.example/a.jpg ",
            "https://cdn.example/a.jpg",
            true,
        ),
        (
            "HTTPS://CDN.example/a.jpg",
            "HTTPS://CDN.example/a.jpg",
            true,
        ),
        ("https://cdn:99/a?x#y", "https://cdn:99/a?x#y", true),
        ("http://cdn.example/a.jpg", fallback, false),
        ("https://user@cdn/a", fallback, false),
        ("//cdn/a", fallback, false),
        ("not a url", fallback, false),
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
fn schedule_datetimes_are_jst_wall_clock_seconds() {
    assert_eq!(
        scheduled_at("2026/12/31 23:59:58"),
        Some(datetime!(2026-12-31 23:59:58 +9))
    );
    assert_eq!(
        scheduled_at(" 2024/02/29 00:00:00 "),
        Some(datetime!(2024-02-29 00:00:00 +9))
    );
    for text in [
        "2026/02/30 10:00:00",
        "2026/2/03 10:00:00",
        "2026/12/31 9:05:07",
        "2026/12/31 24:00:00",
        "26/12/31 10:00:00",
        "2026/12/31 10:00",
        "2026/12/31 10:00:60",
        "2026/12/31 10:00:00Z",
        "2026/12/31T10:00:00",
        "2026/12/31 09:05:07.5",
        "2026/12/31  10:00:00",
    ] {
        assert_eq!(scheduled_at(text), None, "{text:?}");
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
