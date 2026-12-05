use std::collections::HashMap;
use std::sync::LazyLock;

use icu_normalizer::ComposingNormalizerBorrowed;
use regex::Regex;
use serde::Deserialize;

#[cfg(test)]
mod tests;

const HOST_UNIT: &str = "unit-b";
const HOST_SUFFIX: &str = "[유닛b]";
const SUBSCRIPTION_PREFIXES: [&str; 2] = ["유닛b", "unitb"];
const ZERO_WIDTH: [char; 5] = ['\u{200b}', '\u{200c}', '\u{200d}', '\u{2060}', '\u{feff}'];

static RULES: LazyLock<Rules> = LazyLock::new(|| {
    let mut rules: Rules = serde_json::from_str(include_str!("mekparkhost/rules.json"))
        .expect("embedded mekparkhost rules must decode");
    rules.members.sort_by(|left, right| left.id.cmp(&right.id));
    rules
});
static HASH_SPACE: LazyLock<Regex> = LazyLock::new(|| pattern(r"#[\t\n\x0C\r \p{Z}]+"));
static PAIR_SPACE: LazyLock<Regex> =
    LazyLock::new(|| pattern(r"[\t\n\x0C\r \p{Z}]*×[\t\n\x0C\r \p{Z}]*"));
static WORD: LazyLock<Regex> = LazyLock::new(|| pattern(r"^[\p{L}\p{N}]$"));

fn pattern(source: &str) -> Regex {
    Regex::new(source).expect("mekparkhost pattern must compile")
}

#[derive(Deserialize)]
struct Rules {
    units: HashMap<String, Unit>,
    members: Vec<Member>,
    roles: Vec<String>,
    role_prefixes: Vec<String>,
    pairs: Vec<Pair>,
}

#[derive(Deserialize)]
struct Unit {
    channel_id: String,
}

#[derive(Deserialize)]
struct Member {
    id: String,
    unit: String,
    name: String,
    full_name: String,
    given_name: String,
    #[serde(default)]
    tags: Vec<String>,
    #[serde(default)]
    series_tokens: Vec<String>,
}

#[derive(Deserialize)]
struct Pair {
    left: String,
    right: String,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Host {
    pub id: &'static str,
    pub display_name: String,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Participant {
    pub id: &'static str,
    pub name: &'static str,
    pub evidence: Vec<String>,
}

#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct Identity {
    pub unit: Option<&'static str>,
    pub hosts: Vec<Participant>,
    pub guests: Vec<Participant>,
}

#[derive(Default)]
struct Evidence {
    tokens: Vec<String>,
    series: bool,
    explicit: bool,
}

pub fn supports_hosts(channel_id: &str) -> bool {
    RULES.unit_for(channel_id) == Some(HOST_UNIT)
}

pub fn subscription_host(channel_id: &str, host_id: &str) -> Option<Host> {
    if !supports_hosts(channel_id) {
        return None;
    }
    let rules: &'static Rules = &RULES;
    rules
        .member(host_id)
        .filter(|member| member.unit == HOST_UNIT)
        .map(Member::host)
}

pub fn find_subscription_host(query: &str) -> Option<(&'static str, Host)> {
    let mut query = subscription_name(query);
    for prefix in SUBSCRIPTION_PREFIXES {
        if let Some(rest) = query.strip_prefix(prefix) {
            query = rest.to_owned();
        }
    }
    let rules: &'static Rules = &RULES;
    let member = rules.members.iter().find(|member| {
        member.unit == HOST_UNIT
            && [
                &member.id,
                &member.name,
                &member.full_name,
                &member.given_name,
            ]
            .into_iter()
            .any(|name| subscription_name(name) == query)
    })?;
    let channel_id = rules.units.get(HOST_UNIT)?.channel_id.as_str();
    Some((channel_id, member.host()))
}

pub fn identify(channel_id: &str, title: &str) -> Identity {
    let rules: &'static Rules = &RULES;
    let Some(unit) = rules.unit_for(channel_id) else {
        return Identity::default();
    };
    let title = normalize_title(title);
    let mut pairs = rules.pair_evidence(&title);
    let mut primary = None;
    let mut explicit_host = false;
    let mut found = Vec::new();
    for member in &rules.members {
        let mut evidence = member.evidence(&title, &rules.roles, &rules.role_prefixes);
        if let Some(paired) = pairs.remove(member.id.as_str()) {
            evidence.explicit = evidence.explicit || !paired.is_empty();
            evidence.tokens.extend(paired);
        }
        if evidence.tokens.is_empty() {
            continue;
        }
        explicit_host = explicit_host || (evidence.explicit && member.unit == unit);
        if evidence.series && member.unit == unit {
            primary = Some(member.id.as_str());
        }
        found.push((member, evidence));
    }
    let mut identity = Identity {
        unit: Some(unit),
        ..Identity::default()
    };
    for (member, evidence) in found {
        if explicit_host && !evidence.explicit {
            continue;
        }
        let participant = member.participant(evidence.tokens);
        if member.unit == unit && primary.is_none_or(|id| id == member.id) {
            identity.hosts.push(participant);
        } else {
            identity.guests.push(participant);
        }
    }
    identity
}

pub fn display_name(channel_id: &str, title: &str, channel_name: &str) -> String {
    let label = identify(channel_id, title).label();
    match (label.is_empty(), channel_name.is_empty()) {
        (true, _) => channel_name.to_owned(),
        (false, true) => label,
        (false, false) => format!("{channel_name} · {label}"),
    }
}

impl Identity {
    pub fn label(&self) -> String {
        if self.hosts.is_empty() {
            return String::new();
        }
        let hosts = names(&self.hosts);
        if self.guests.is_empty() {
            hosts
        } else {
            format!("{hosts} (게스트: {})", names(&self.guests))
        }
    }

    pub fn matches_subscription(&self, host_id: &str) -> bool {
        if host_id.is_empty() {
            return true;
        }
        if self.unit != Some(HOST_UNIT)
            || RULES.member(host_id).map(|member| member.unit.as_str()) != self.unit
        {
            return false;
        }
        self.hosts.is_empty() || self.hosts.iter().any(|host| host.id == host_id)
    }
}

impl Rules {
    fn unit_for(&self, channel_id: &str) -> Option<&str> {
        self.units
            .iter()
            .find(|(_, unit)| unit.channel_id == channel_id)
            .map(|(id, _)| id.as_str())
    }

    fn member(&self, id: &str) -> Option<&Member> {
        self.members.iter().find(|member| member.id == id)
    }

    fn pair_evidence(&self, title: &str) -> HashMap<&str, Vec<String>> {
        let mut evidence: HashMap<&str, Vec<String>> = HashMap::new();
        if !title.contains('×') {
            return evidence;
        }
        let joined = PAIR_SPACE
            .replace_all(&title.replace('#', ""), "×")
            .into_owned();
        let found: Vec<_> = self
            .full_name_pairs(&joined)
            .chain(self.given_name_pairs(&joined))
            .collect();
        for (left, right, token) in found {
            evidence.entry(left).or_default().push(token.clone());
            evidence.entry(right).or_default().push(token);
        }
        evidence
    }

    fn full_name_pairs<'r, 't>(
        &'r self,
        title: &'t str,
    ) -> impl Iterator<Item = (&'r str, &'r str, String)> + use<'r, 't> {
        self.members
            .iter()
            .flat_map(move |left| {
                self.members
                    .iter()
                    .filter(move |right| right.id != left.id)
                    .map(move |right| (left, right))
            })
            .filter_map(move |(left, right)| {
                let token = format!("{}×{}", left.full_name, right.full_name);
                contains_token(title, &token, false, &[]).then_some((
                    left.id.as_str(),
                    right.id.as_str(),
                    token,
                ))
            })
    }

    fn given_name_pairs<'r, 't>(
        &'r self,
        title: &'t str,
    ) -> impl Iterator<Item = (&'r str, &'r str, String)> + use<'r, 't> {
        self.pairs.iter().filter_map(move |pair| {
            let (left, right) = (self.member(&pair.left)?, self.member(&pair.right)?);
            let token = format!("{}×{}", left.given_name, right.given_name);
            contains_token(title, &token, true, &[]).then_some((
                left.id.as_str(),
                right.id.as_str(),
                token,
            ))
        })
    }
}

impl Member {
    fn host(&'static self) -> Host {
        Host {
            id: &self.id,
            display_name: format!("{}{HOST_SUFFIX}", self.name),
        }
    }

    fn participant(&'static self, evidence: Vec<String>) -> Participant {
        Participant {
            id: &self.id,
            name: &self.name,
            evidence,
        }
    }

    fn evidence(&self, title: &str, roles: &[String], role_prefixes: &[String]) -> Evidence {
        let mut found = Evidence::default();
        if title.contains(&self.full_name) {
            found.tokens.push(self.full_name.clone());
            found.explicit = contains_token(title, &format!("#{}", self.full_name), true, &[]);
        }
        for tag in self.tags.iter().filter(|tag| title.contains(tag.as_str())) {
            found.tokens.push(tag.clone());
            found.explicit = true;
        }
        for token in self
            .series_tokens
            .iter()
            .filter(|token| title.contains(token.as_str()))
        {
            found.tokens.push(token.clone());
            found.series = true;
            found.explicit = true;
        }
        for role in roles {
            let token = format!("{}{role}", self.given_name);
            if contains_token(title, &token, true, role_prefixes) {
                found.tokens.push(token);
                found.explicit = true;
            }
        }
        found
    }
}

fn names(participants: &[Participant]) -> String {
    participants
        .iter()
        .map(|participant| participant.name)
        .collect::<Vec<_>>()
        .join(" / ")
}

fn normalize_title(title: &str) -> String {
    let normalized = ComposingNormalizerBorrowed::new_nfkc().normalize(title);
    let visible: String = normalized
        .chars()
        .filter(|character| !ZERO_WIDTH.contains(character))
        .collect();
    HASH_SPACE.replace_all(&visible, "#").into_owned()
}

fn subscription_name(value: &str) -> String {
    normalize_title(value)
        .chars()
        .filter(|character| !character.is_whitespace())
        .filter_map(|character| character.to_lowercase().next())
        .collect()
}

fn word(character: char) -> bool {
    WORD.is_match(character.encode_utf8(&mut [0; 4]))
}

fn contains_token(title: &str, token: &str, possessive: bool, prefixes: &[String]) -> bool {
    if token.is_empty() {
        return false;
    }
    let mut offset = 0;
    while let Some(found) = title[offset..].find(token) {
        let start = offset + found;
        let end = start + token.len();
        let right = title[end..].chars().next();
        let right_bounded = !right.is_some_and(word) || (possessive && right == Some('の'));
        if right_bounded && left_bounded(&title[..start], prefixes) {
            return true;
        }
        offset = end;
    }
    false
}

fn left_bounded(before: &str, prefixes: &[String]) -> bool {
    let bounded = |text: &str| !text.chars().next_back().is_some_and(word);
    bounded(before)
        || prefixes
            .iter()
            .any(|prefix| before.strip_suffix(prefix.as_str()).is_some_and(bounded))
}
