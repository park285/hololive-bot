use super::*;

#[test]
fn parse_normalizes_width_case_hash_and_spaces() {
    for (raw, want) in [
        ("게임", Type::Game),
        ("#게임", Type::Game),
        ("ｇａｍｅ", Type::Game),
        ("ＡＳＭＲ", Type::Asmr),
        ("Watch Party", Type::Watchalong),
        ("＃競馬", Type::HorseRacing),
        ("  KARAOKE ", Type::Singing),
        ("미분류", Type::Unknown),
    ] {
        assert_eq!(Type::parse(raw), Some(want), "{raw}");
    }
}

#[test]
fn parse_rejects_unknown_and_bare_member_korean() {
    assert_eq!(Type::parse("정체불명"), None);
    assert_eq!(Type::parse("멤버"), None);
    assert!(!Type::is_alias(""));
}

#[test]
fn codes_round_trip_and_labels_match_go() {
    for kind in Type::ALL {
        assert_eq!(Type::from_code(kind.code()), Some(kind));
        assert_eq!(Type::parse(kind.code()), Some(kind));
    }
    assert_eq!(Type::from_code("Game"), None);
    assert_eq!(Type::News.label(), "뉴스/공지");
    assert_eq!(Type::Unknown.label(), "미분류");
    assert_eq!(Type::HorseRacing.code(), "horse_racing");
}
