use std::collections::HashSet;

use hololive_store::member::{Member, Roster};
use icu_normalizer::ComposingNormalizerBorrowed;

use super::types::{Korean, Row};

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
mod tests;
