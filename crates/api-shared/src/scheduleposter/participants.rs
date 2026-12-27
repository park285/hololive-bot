use std::collections::HashSet;

use hololive_store::member::{Member, Roster};
use icu_normalizer::ComposingNormalizerBorrowed;

use super::{Korean, Row};

const OTHERS_MARKER: &str = "그 외 참가자";

pub struct Participants<'a> {
    pub owner: &'a Member,
    roster: &'a Roster,
    pub channels: Vec<&'a str>,
    pub host: Option<&'a str>,
}

fn participant(name: &str) -> &str {
    let name = name.trim().trim_prefix('@');
    let name = [" (게스트)", " (호스트)", " (진행자)"]
        .iter()
        .find_map(|suffix| name.strip_suffix(suffix))
        .unwrap_or(name);
    name.trim_suffix(" 선배")
}

fn normalize_label(name: &str) -> String {
    ComposingNormalizerBorrowed::new_nfkc()
        .normalize(name)
        .split_whitespace()
        .collect::<Vec<_>>()
        .join(" ")
}

impl<'a> Participants<'a> {
    fn printed_mentions(roster: &'a Roster, row: &Row) -> Vec<&'a str> {
        if !row.with_ko.is_empty()
            || !row.place_ko.is_empty()
            || !row.note_ko.trim().is_empty()
            || !row.badges.iter().any(|badge| badge == "コラボ")
        {
            return Vec::new();
        }
        ComposingNormalizerBorrowed::new_nfkc()
            .normalize(&row.source_text)
            .split_whitespace()
            .rev()
            .map_while(|word| roster.resolve(word.strip_prefix('@')?))
            .collect()
    }

    pub fn read(owner: &'a Member, roster: &'a Roster, row: &Row) -> Self {
        let host = row
            .place_ko
            .trim()
            .strip_suffix(" 채널")
            .and_then(|name| roster.resolve(participant(name)));
        let mut channels = vec![owner.channel_id.as_str()];
        let mentions = row
            .with_ko
            .iter()
            .filter_map(|name| roster.resolve(participant(name)));
        for channel in mentions
            .chain(host)
            .chain(Self::printed_mentions(roster, row))
        {
            if !channels.contains(&channel) {
                channels.push(channel);
            }
        }
        Self {
            owner,
            roster,
            channels,
            host,
        }
    }

    pub fn for_channel(&self, channel: &str, row: &Row) -> Korean {
        let with_ko: Vec<String> = self
            .channels
            .iter()
            .filter(|&&id| id != channel)
            .filter_map(|id| self.roster.find(id))
            .map(|member| member.display_name().to_owned())
            .collect();
        let place_ko = if self.host == Some(channel) {
            String::new()
        } else {
            row.place_ko.clone()
        };
        Korean {
            title_ko: row.title_ko.clone(),
            with_ko,
            place_ko,
            tags_ko: row.tags_ko.clone(),
            note_ko: String::new(),
        }
    }

    pub fn has_overflow_marker(row: &Row) -> bool {
        let normalizer = ComposingNormalizerBorrowed::new_nfkc();
        row.with_ko.iter().any(|name| {
            normalizer
                .normalize(name)
                .split_whitespace()
                .eq(OTHERS_MARKER.split_whitespace())
        })
    }

    pub fn external_guests(&self, row: &Row) -> HashSet<String> {
        let mut external = HashSet::new();
        for raw in &row.with_ko {
            let trimmed = participant(raw);
            if trimmed.is_empty() || self.roster.resolve(trimmed).is_some() {
                continue;
            }
            external.insert(normalize_label(trimmed).to_lowercase());
        }
        external
    }
}

#[cfg(test)]
mod tests {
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
}
