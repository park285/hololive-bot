use super::{MAX_VIDEOS, path, video_ids};

#[test]
fn alarm_links_round_trip_through_the_page_query() {
    let ids = ["EMyHiH_PuAI", "pfB57K1QmQc", "kKhbDMc-oYQ"];
    let link = path(ids).expect("valid ids");
    assert_eq!(link, "/streams?v=EMyHiH_PuAI&v=pfB57K1QmQc&v=kKhbDMc-oYQ");
    let query = link.split_once('?').expect("query").1;
    assert_eq!(video_ids(query).expect("parsed"), ids);
}

#[test]
fn page_links_refuse_bad_or_too_many_videos() {
    assert_eq!(path([]), None);
    assert_eq!(path(["EMyHiH_PuA"]), None);
    assert_eq!(path(["EMyHiH_PuA<"]), None);
    let many: Vec<String> = (0..=MAX_VIDEOS).map(|n| format!("video{n:06}")).collect();
    assert_eq!(path(many.iter().map(String::as_str)), None);
    assert!(path(many[..MAX_VIDEOS].iter().map(String::as_str)).is_some());
}

#[test]
fn page_queries_dedupe_and_reject_hostile_input() {
    assert_eq!(
        video_ids("v=EMyHiH_PuAI&ch=x&v=EMyHiH_PuAI").expect("deduped"),
        ["EMyHiH_PuAI"]
    );
    assert_eq!(video_ids(""), None);
    assert_eq!(video_ids("ch=UC123"), None);
    assert_eq!(video_ids("v=%3Cscript%3E"), None);
    let over: Vec<String> = (0..=MAX_VIDEOS).map(|n| format!("v=video{n:06}")).collect();
    assert_eq!(video_ids(&over.join("&")), None);
}
