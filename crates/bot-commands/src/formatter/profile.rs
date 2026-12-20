use hololive_store::member::Member;
use hololive_store::template::{self as view, TemplateKey};
use percent_encoding::{AsciiSet, NON_ALPHANUMERIC, utf8_percent_encode};
use reqwest::Url;
use time::Date;

use super::Reply;

const YOUTUBE_CHANNEL: &str = "https://www.youtube.com/channel/";
const PATH_SEGMENT: &AsciiSet = &NON_ALPHANUMERIC
    .remove(b'-')
    .remove(b'_')
    .remove(b'.')
    .remove(b'~');

fn row(label: &str, value: String) -> view::ProfileRow {
    view::ProfileRow {
        label: label.to_owned(),
        value,
        multiline: false,
    }
}

fn names(member: &Member) -> Vec<String> {
    let mut names: Vec<String> = Vec::with_capacity(3);
    for name in [&member.name_ko, &member.name, &member.name_ja] {
        let name = name.trim();
        if !name.is_empty() && !names.iter().any(|known| known == name) {
            names.push(name.to_owned());
        }
    }
    names
}

fn data_rows(member: &Member) -> Vec<view::ProfileRow> {
    let mut rows = Vec::with_capacity(5);
    if !member.org.is_empty() {
        rows.push(row("소속", member.org.clone()));
    }
    if !member.units.is_empty() {
        rows.push(row("기수·유닛", member.units.join(" / ")));
    }
    let status = if member.is_graduated {
        "졸업·활동 종료"
    } else {
        "활동 중"
    };
    rows.push(row("활동 상태", status.to_owned()));
    if let Some(birthday) = member.birthday {
        rows.push(row("생일", month_day(birthday)));
    }
    if let Some(debut) = member.debut_date {
        rows.push(row(
            "데뷔일",
            format!("{:04}년 {}", debut.year(), month_day(debut)),
        ));
    }
    rows
}

pub(super) fn profile_link(raw: &str) -> String {
    Url::parse(raw.trim())
        .ok()
        .filter(|url| url.has_host() && matches!(url.scheme(), "http" | "https"))
        .map_or_else(String::new, String::from)
}

fn month_day(date: Date) -> String {
    format!("{}월 {}일", u8::from(date.month()), date.day())
}

fn profile(member: &Member) -> view::Profile {
    let mut social_links = Vec::with_capacity(1);
    if !member.channel_id.is_empty() {
        social_links.push(view::ProfileLink {
            label: "YouTube".to_owned(),
            url: format!(
                "{YOUTUBE_CHANNEL}{}",
                utf8_percent_encode(&member.channel_id, PATH_SEGMENT)
            ),
        });
    }
    view::Profile {
        names: names(member),
        data_rows: data_rows(member),
        social_links,
        official_url: profile_link(&member.official_url),
        ..view::Profile::default()
    }
}

impl Reply<'_> {
    pub async fn member_info(self, member: &Member) -> String {
        self.for_channel(&member.channel_id)
            .render_response(TemplateKey::CmdProfile, &profile(member), true)
            .await
    }
}
