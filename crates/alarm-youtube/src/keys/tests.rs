use time::{Duration, OffsetDateTime, UtcOffset};

use super::{Category, Event, TitleFingerprint, claim, notified};

fn unix(seconds: i64) -> OffsetDateTime {
    OffsetDateTime::from_unix_timestamp(seconds).expect("unix time in range")
}

fn at() -> OffsetDateTime {
    unix(1_796_474_096) + Duration::milliseconds(789)
}

fn later() -> OffsetDateTime {
    unix(1_796_443_500).to_offset(UtcOffset::from_hms(9, 0, 0).expect("offset"))
}

fn event(title: &'static str) -> Event<'static> {
    Event {
        room_id: "room 1",
        channel_id: "UCx",
        stream_id: "vid1",
        title,
    }
}

#[test]
fn title_fingerprints_match_the_go_vectors() {
    let cases = [
        ("【ホロライブ】配信！", "69764d3995043fe8"),
        ("", "36bbe50ed96841d1"),
        ("   ", "36bbe50ed96841d1"),
        ("İSTANBUL Live", "1ca0b7e3e7ea505f"),
        ("ΟΔΟΣ ΚΑΛΟΣ", "67676ebb0ce65b65"),
        ("🎉 Party!! ☆彡", "480ba2367220171d"),
        ("Minecraft配信", "8a8c6a879ebe7e03"),
        ("A?(b)&c,d:e;f — x\u{2019}y", "cc208bb320a02103"),
        ("クリアする!そして", "32c1f73eaa1e8884"),
        ("\u{a0}Mixed\tCase\u{2003}", "4633698b96b40736"),
    ];
    for (title, expected) in cases {
        let fingerprint = TitleFingerprint::new(title, "Ab-C_d.E").to_string();
        assert_eq!(fingerprint, expected, "{title:?}");
    }
    assert_eq!(
        TitleFingerprint::new(" ", "-_.").to_string(),
        "630c74b2de456692"
    );
}

#[test]
fn full_width_punctuation_shares_a_fingerprint_with_half_width() {
    for (a, b) in [
        ("クリアする!そして", "クリアする！そして"),
        ("本当に?マジで", "本当に？マジで"),
        ("テスト!方送(開始)", "テスト！方送（開始）"),
        ("【ホロライブ】配信", "ホロライブ配信"),
    ] {
        assert_eq!(
            TitleFingerprint::new(a, "s"),
            TitleFingerprint::new(b, "s"),
            "{a} {b}"
        );
    }
}

#[test]
fn claim_keys_match_the_go_vectors() {
    assert_eq!(
        claim("room 1", "vid1", Some(at()), Category::Target),
        "notified:claim:room 1:vid1:1796474040:target"
    );
    assert_eq!(
        claim("room 1", "vid1", None, Category::Live),
        "notified:claim:room 1:vid1:0:live"
    );
    assert_eq!(
        claim("r", "v", Some(unix(-30)), Category::Minutes(3)),
        "notified:claim:r:v:-60:3"
    );
    assert_eq!(
        event("【ホロライブ】配信！").claim(Some(later()), Category::LiveCatchup),
        "notified:claim:event:room 1:UCx:1796443500:69764d3995043fe8:live_catchup"
    );
    assert_eq!(
        event("").claim(None, Category::Target),
        "notified:claim:event:room 1:UCx:0:102e4b507a9ebe0a:target"
    );
    assert_eq!(notified("vid1"), "notified:vid1");
}

#[test]
fn schedule_keys_match_the_go_vectors() {
    assert_eq!(
        event("Minecraft配信").upcoming(at()),
        "notified:upcoming:event:room 1:UCx:1796474040:8a8c6a879ebe7e03"
    );
    assert_eq!(
        event("").room_transition(at(), later()),
        "notified:schedule:transition:room:room 1:vid1:1796474040:1796443500"
    );
    assert_eq!(
        event("🎉 Party!! ☆彡").schedule_index(),
        "notified:schedule:index:room 1:UCx:480ba2367220171d"
    );
    assert_eq!(
        event("İSTANBUL Live").schedule_transition(at(), later()),
        "notified:schedule:transition:event:room 1:UCx:1ca0b7e3e7ea505f:1796474040:1796443500"
    );
}

#[test]
fn categories_name_the_reminder_relative_to_the_targets() {
    let categories =
        [0, 3, 7, -2].map(|minutes| Category::before_start(&[5, 3, 1], minutes).to_string());

    assert_eq!(categories, ["live", "target", "7", "-2"]);
    assert_eq!(Category::LiveCatchup.to_string(), "live_catchup");
}
