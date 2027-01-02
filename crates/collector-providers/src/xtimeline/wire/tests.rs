use std::assert_matches;

use hololive_model::contracts::xtimeline::{Author, Post, Quote};

use super::{DecodeError, Link, Tweet, decode, display_text, posted_at};

const MEMBER: &str = "1000000000000000001";
const PAGE: &[u8] = include_bytes!("testdata/profile_timeline.json");

fn member() -> Author {
    Author {
        id: MEMBER.to_owned(),
        name: "Member".to_owned(),
    }
}

fn plain(id: &str, posted_at: &str, text: &str) -> Post {
    Post {
        id: id.to_owned(),
        author: member(),
        posted_at: posted_at.parse().expect("posted_at"),
        text: text.to_owned(),
        reply: false,
        photos: Vec::new(),
        quote: None,
    }
}

fn link(url: &str, expanded_url: &str) -> Link {
    Link {
        url: Some(url.to_owned()),
        expanded_url: Some(expanded_url.to_owned()),
    }
}

#[test]
fn a_page_keeps_only_the_members_own_posts() {
    let page = decode(PAGE, MEMBER).expect("page");
    let expected = vec![
        Post {
            photos: vec!["https://pbs.twimg.com/media/pinned.jpg?name=orig".to_owned()],
            ..plain("500", "2026-01-01T09:00:00Z", "Pinned")
        },
        Post {
            photos: vec![
                "https://pbs.twimg.com/media/one.jpg?name=orig".to_owned(),
                "https://pbs.twimg.com/media/two.png?name=orig".to_owned(),
            ],
            ..plain(
                "910",
                "2026-12-31T13:28:02Z",
                "Schedule <week 1> & more https://youtu.be/abcdefghijk",
            )
        },
        plain("900", "2026-12-31T10:00:00Z", "Thread start"),
        Post {
            reply: true,
            ..plain("901", "2026-12-31T10:05:00Z", "Thread end")
        },
        Post {
            quote: Some(Quote {
                author: Author {
                    id: "2000000000000000002".to_owned(),
                    name: "Other".to_owned(),
                },
                posted_at: "2026-12-30T21:00:00Z".parse().expect("quoted posted_at"),
                text: "Quoted \"line\" ".to_owned(),
            }),
            ..plain(
                "890",
                "2026-12-30T22:00:00Z",
                "Look at this https://twitter.com/other/status/880",
            )
        },
        plain(
            "870",
            "2026-12-29T08:30:00Z",
            "Long post in full with https://example.com/full inside",
        ),
    ];
    assert_eq!(page.posts, expected);
}

#[test]
fn a_page_reports_its_bounds_without_the_pinned_post() {
    let page = decode(PAGE, MEMBER).expect("page");
    assert_eq!(page.entries, 5);
    assert_eq!(page.newest_entry, Some(910));
    assert_eq!(page.oldest_entry, Some(870));
    assert_eq!(
        page.reach,
        Some("2026-12-29T08:30:00Z".parse().expect("reach"))
    );
    assert_eq!(page.bottom.as_deref(), Some("bottom-cursor"));
}

#[test]
fn entries_of_another_account_are_counted_but_set_no_bounds() {
    let page = decode(PAGE, "2000000000000000002").expect("page");
    assert_eq!(page.posts, Vec::<Post>::new());
    assert_eq!(page.entries, 5);
    assert_eq!(
        (page.newest_entry, page.oldest_entry, page.reach),
        (None, None, None)
    );
    assert_eq!(page.bottom.as_deref(), Some("bottom-cursor"));
}

#[test]
fn an_older_post_of_another_account_does_not_move_the_bounds() {
    let page = String::from_utf8(PAGE.to_vec()).expect("fixture");
    let member = format!("\"rest_id\": \"{MEMBER}\"");
    let split = page.rfind(&member).expect("last author");
    let (kept, last) = page.split_at(split);
    let promoted = [kept, &last.replacen(MEMBER, "3000000000000000003", 1)].concat();
    let page = decode(promoted.as_bytes(), MEMBER).expect("page");
    assert_eq!(page.entries, 5);
    assert_eq!(page.oldest_entry, Some(890));
    assert_eq!(
        page.reach,
        Some("2026-12-30T22:00:00Z".parse().expect("reach"))
    );
    assert!(page.posts.iter().all(|post| post.id != "870"));
}

#[test]
fn an_unreadable_post_of_another_account_does_not_fail_the_page() {
    let mut page: serde_json::Value = serde_json::from_slice(PAGE).expect("fixture");
    let timeline =
        &mut page["data"]["user_result_by_rest_id"]["result"]["profile_timeline_v2"]["timeline"];
    let entries = timeline["instructions"]
        .as_array_mut()
        .expect("instructions")
        .iter_mut()
        .find_map(|instruction| instruction.get_mut("entries")?.as_array_mut())
        .expect("entries");
    entries.push(serde_json::json!({"content": {
        "__typename": "TimelineTimelineItem",
        "content": {"tweet_results": {"result": {
            "__typename": "Tweet",
            "rest_id": "860",
            "core": {"user_results": {}},
            "legacy": {"user_id_str": "2000000000000000002"}
        }}}
    }}));
    let body = serde_json::to_vec(&page).expect("page");
    let read = decode(&body, MEMBER).expect("page");
    assert_eq!(read.posts, decode(PAGE, MEMBER).expect("fixture").posts);
    assert_eq!((read.entries, read.oldest_entry), (6, Some(870)));
}

#[test]
fn an_unreadable_quote_keeps_the_post_and_names_what_is_missing() {
    let page = String::from_utf8(PAGE.to_vec()).expect("fixture");
    let undated = page.replacen("Wed Dec 30 21:00:00 +0000 2026", "yesterday", 1);
    assert_ne!(undated, page);
    let posts = decode(undated.as_bytes(), MEMBER).expect("page").posts;
    let quoting = posts.iter().find(|post| post.id == "890").expect("post");
    assert_eq!(quoting.quote, None);

    let unsigned: Tweet = serde_json::from_value(serde_json::json!({
        "__typename": "Tweet",
        "rest_id": "880",
        "legacy": {"created_at": "Wed Dec 30 21:00:00 +0000 2026"}
    }))
    .expect("quoted post");
    assert_matches!(unsigned.quote(), Err(DecodeError::Post("author")));
}

#[test]
fn a_document_without_a_timeline_reports_the_api_codes() {
    let limited = br#"{"errors":[{"message":"Rate limit exceeded","code":88}]}"#;
    assert_matches!(decode(limited, MEMBER), Err(DecodeError::Missing(codes)) if codes == [88]);
    let unavailable =
        br#"{"data":{"user_result_by_rest_id":{"result":{"__typename":"UserUnavailable"}}}}"#;
    assert_matches!(decode(unavailable, MEMBER), Err(DecodeError::Missing(codes)) if codes.is_empty());
    assert_matches!(decode(b"<html>", MEMBER), Err(DecodeError::Json(_)));
}

#[test]
fn a_post_without_identity_or_time_fails_the_page() {
    let page = String::from_utf8(PAGE.to_vec()).expect("fixture");
    let undated = page.replacen("Thu Dec 31 13:28:02 +0000 2026", "yesterday", 1);
    assert_matches!(
        decode(undated.as_bytes(), MEMBER),
        Err(DecodeError::Post("creation time"))
    );
    let unnamed = page.replacen("\"rest_id\": \"910\"", "\"rest_id\": \"x\"", 2);
    assert_matches!(
        decode(unnamed.as_bytes(), MEMBER),
        Err(DecodeError::Post("identity"))
    );
}

#[test]
fn a_nul_character_becomes_a_space_because_jsonb_cannot_store_it() {
    let page = String::from_utf8(PAGE.to_vec()).expect("fixture");
    assert!(page.contains("Thread start") && page.contains("\"Other\""));
    let page = page
        .replace("Thread start", "Thread\\u0000start")
        .replace("\"Other\"", "\"Ot\\u0000her\"");
    let posts = decode(page.as_bytes(), MEMBER).expect("page").posts;
    let texts: Vec<_> = posts.iter().map(|post| post.text.as_str()).collect();
    assert!(texts.contains(&"Thread start"), "{texts:?}");
    let stored = serde_json::to_string(&posts).expect("payload");
    assert!(stored.contains("Ot her"), "{stored}");
    assert!(!stored.contains("\\u0000"), "{stored}");
}

#[test]
fn creation_times_follow_the_legacy_format() {
    let at = posted_at("Tue Feb 29 23:59:59 +0000 2028").expect("leap day");
    assert_eq!(at.to_string(), "2028-02-29T23:59:59Z");
    let offset = posted_at("Tue Feb 29 23:59:59 +0900 2028").expect("offset");
    assert_eq!(offset.to_string(), "2028-02-29T14:59:59Z");
    for invalid in [
        "Tue Feb 30 23:59:59 +0000 2028",
        "Tue Feb 29 23:59 +0000 2028",
        "2028-02-29T23:59:59Z",
        "",
    ] {
        assert_eq!(posted_at(invalid), None, "{invalid}");
    }
}

#[test]
fn display_text_expands_links_and_drops_the_rest() {
    let links = [
        link("https://t.co/AAAAAAAAAA", "https://example.com/a?b=1&c=2"),
        link("https://t.co/BBBBBBBBBB", "https://x.com/i/web/status/1"),
    ];
    assert_eq!(
        display_text(
            "one https://t.co/AAAAAAAAAA two https://t.co/BBBBBBBBBB three https://t.co/CCCCCCCCCC\nhttp://t.co/DDDDDDDDDD &amp;amp; &#39;x&#39; https://t.co/short &unknown;",
            &links
        ),
        "one https://example.com/a?b=1&c=2 two  three\n &amp; 'x' https://t.co/short &unknown;"
    );
}
