use std::collections::HashSet;

use hololive_store::member::{Member, Roster};
use time::macros::date;

use super::Participants;
use crate::scheduleposter::{Row, RowStatus};

fn test_member(id: i32, channel: &str, short_ko: &str, name_ja: &str) -> Member {
    Member {
        id,
        channel_id: channel.to_owned(),
        name: short_ko.to_owned(),
        name_ja: name_ja.to_owned(),
        short_korean_name: short_ko.to_owned(),
        ..Member::default()
    }
}

#[test]
fn participants_resolves_suffixes_host_place_and_printed_mentions() {
    let owner = test_member(1, "UC_A", "츠즈리", "綴理");
    let guest = test_member(2, "UC_B", "소피아", "そぴあ");
    let host = test_member(3, "UC_C", "쿄코", "京子");
    let roster = Roster::new(vec![owner.clone(), guest, host]);

    let mut row = Row::new(date!(2026 - 12 - 16), RowStatus::Planned, "src");
    "합방".clone_into(&mut row.title_ko);
    row.with_ko = vec![
        "@소피아 (게스트)".to_owned(),
        "쿄코 선배".to_owned(),
        "외부게스트".to_owned(),
        "외부게스트".to_owned(),
    ];
    "쿄코 채널".clone_into(&mut row.place_ko);
    let cast = Participants::read(&owner, &roster, &row);
    assert_eq!(cast.channels, ["UC_A", "UC_B", "UC_C"]);
    assert_eq!(cast.host, Some("UC_C"));
    assert_eq!(
        cast.external_guests(&row),
        HashSet::from(["외부게스트".to_owned()])
    );
    let for_host = cast.for_channel("UC_C", &row);
    assert_eq!(for_host.with_ko, ["츠즈리", "소피아"]);
    assert_eq!(for_host.place_ko, "");

    let mut printed = Row::new(
        date!(2026 - 12 - 17),
        RowStatus::Planned,
        "コラボ配信 ＠そぴあ",
    );
    printed.badges = vec!["コラボ".to_owned()];
    let printed_cast = Participants::read(&owner, &roster, &printed);
    assert_eq!(printed_cast.channels, ["UC_A", "UC_B"]);

    let mut overflow = Row::new(date!(2026 - 12 - 18), RowStatus::Planned, "src");
    overflow.with_ko = vec!["소피아".to_owned(), "그 외 참가자".to_owned()];
    assert!(Participants::has_overflow_marker(&overflow));
}
