use std::path::PathBuf;

use hololive_shared::member::{Aliases, Member};
use serde::Deserialize;
use time::{Date, Month};

#[derive(Deserialize)]
struct HarnessMember {
    channel_id: String,
    name: String,
    name_ja: String,
    name_ko: String,
    short_ko: String,
    aliases: Aliases,
}

pub fn go_testdata(name: &str) -> PathBuf {
    PathBuf::from(env!("CARGO_MANIFEST_DIR"))
        .join("internal/planes/admin/internal/scheduleposter/testdata")
        .join(name)
}

pub fn rows_text(name: &str) -> String {
    std::fs::read_to_string(go_testdata("rows").join(name)).expect("harness fixture is readable")
}

pub fn rows_fixture<T: for<'de> Deserialize<'de>>(name: &str) -> T {
    serde_json::from_str(&rows_text(name)).expect("harness fixture decodes")
}

pub fn date(text: &str) -> Date {
    let parts: Vec<i32> = text
        .split('-')
        .map(|part| part.parse().expect("number"))
        .collect();
    let month = Month::try_from(u8::try_from(parts[1]).expect("month")).expect("month");
    Date::from_calendar_date(parts[0], month, u8::try_from(parts[2]).expect("day")).expect("date")
}

pub fn members() -> Vec<Member> {
    rows_fixture::<Vec<HarnessMember>>("members.json")
        .into_iter()
        .map(|member| Member {
            channel_id: member.channel_id,
            name: member.name,
            name_ja: member.name_ja,
            name_ko: member.name_ko,
            short_korean_name: member.short_ko,
            aliases: member.aliases,
            ..Member::default()
        })
        .collect()
}
