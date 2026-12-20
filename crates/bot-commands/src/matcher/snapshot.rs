use std::collections::{HashMap, HashSet};
use std::sync::Arc;

use hololive_store::member::{Member, Roster};

use super::Lookup;
use super::normalize::{normalize_key, normalize_suffix};

const PREFERRED_ORG: &str = "Hololive";
const MAX_AMBIGUOUS_CANDIDATES: usize = 10;

#[derive(Debug)]
struct Entry {
    member: usize,
    name: String,
    aliases: Vec<String>,
}

#[derive(Debug)]
pub(super) struct Unit {
    pub(super) name: String,
    pub(super) entries: Vec<usize>,
}

#[derive(Debug)]
pub(super) struct Snapshot {
    roster: Arc<Roster>,
    entries: Vec<Entry>,
    exact_names: HashMap<String, Vec<usize>>,
    exact_aliases: HashMap<String, Vec<usize>>,
    by_channel: HashMap<String, usize>,
    units: HashMap<String, Unit>,
}

impl Snapshot {
    pub(super) fn new(roster: Arc<Roster>) -> Self {
        let mut snapshot = Self {
            entries: Vec::with_capacity(roster.members().len()),
            exact_names: HashMap::new(),
            exact_aliases: HashMap::new(),
            by_channel: HashMap::new(),
            units: HashMap::new(),
            roster,
        };
        let roster = Arc::clone(&snapshot.roster);
        for (index, member) in roster.members().iter().enumerate() {
            if !member.channel_id.is_empty() {
                snapshot.add(index, member);
            }
        }
        snapshot
    }

    fn add(&mut self, index: usize, member: &Member) {
        let entry_index = self.entries.len();
        let mut name = normalize_suffix(&member.name);
        if name.is_empty() {
            name = normalize_suffix(candidate_name(member));
        }
        let aliases: Vec<String> = member
            .aliases
            .iter()
            .chain([member.name_ja.as_str(), &member.name_ko])
            .map(normalize_suffix)
            .filter(|alias| !alias.is_empty())
            .collect();
        self.by_channel
            .entry(member.channel_id.clone())
            .or_insert(entry_index);
        append(&mut self.exact_names, &name, entry_index);
        for alias in &aliases {
            append(&mut self.exact_aliases, alias, entry_index);
        }
        for unit in &member.units {
            let group = self
                .units
                .entry(normalize_key(unit))
                .or_insert_with(|| Unit {
                    name: unit.clone(),
                    entries: Vec::new(),
                });
            if group.entries.last() != Some(&entry_index) {
                group.entries.push(entry_index);
            }
        }
        self.entries.push(Entry {
            member: index,
            name,
            aliases,
        });
    }

    pub(super) fn is_built_from(&self, roster: &Arc<Roster>) -> bool {
        Arc::ptr_eq(&self.roster, roster)
    }

    pub(super) fn member(&self, entry: usize) -> &Member {
        &self.roster.members()[self.entries[entry].member]
    }

    pub(super) fn by_channel(&self, channel_id: &str) -> Option<&Member> {
        self.by_channel
            .get(channel_id)
            .map(|&entry| self.member(entry))
    }

    pub(super) fn unit(&self, key: &str) -> Option<&Unit> {
        self.units.get(key)
    }

    pub(super) fn exact_names(&self, key: &str) -> &[usize] {
        self.exact_names.get(key).map_or(&[], Vec::as_slice)
    }

    pub(super) fn exact_aliases(&self, key: &str) -> &[usize] {
        self.exact_aliases.get(key).map_or(&[], Vec::as_slice)
    }

    fn preferred(&self, entries: &[usize]) -> Option<&Member> {
        let first = *entries.first()?;
        let preferred = entries
            .iter()
            .copied()
            .find(|&entry| self.member(entry).org() == PREFERRED_ORG)
            .filter(|_| entries.len() > 1);
        Some(self.member(preferred.unwrap_or(first)))
    }

    fn partial(
        &self,
        query: &str,
        org: Option<&str>,
        matches: impl Fn(&Entry) -> bool,
    ) -> Vec<usize> {
        if query.is_empty() {
            return Vec::new();
        }
        self.entries
            .iter()
            .enumerate()
            .filter(|&(index, entry)| self.in_org(index, org) && matches(entry))
            .map(|(index, _)| index)
            .collect()
    }

    fn partial_matches(&self, query: &str, org: Option<&str>) -> Vec<usize> {
        let overlaps = |candidate: &str| candidate.contains(query) || query.contains(candidate);
        let names = self.partial(query, org, |entry| {
            !entry.name.is_empty() && overlaps(&entry.name)
        });
        if !names.is_empty() {
            return names;
        }
        self.partial(query, org, |entry| {
            entry.aliases.iter().any(|alias| overlaps(alias))
        })
    }

    fn in_org(&self, entry: usize, org: Option<&str>) -> bool {
        org.is_none_or(|org| self.member(entry).org().eq_ignore_ascii_case(org))
    }

    fn exact_in_org(&self, entries: &[usize], org: Option<&str>) -> Option<&Member> {
        let entries: Vec<usize> = entries
            .iter()
            .copied()
            .filter(|&entry| self.in_org(entry, org))
            .collect();
        self.preferred(&entries)
    }

    pub(super) fn resolve(&self, query: &str, org: Option<&str>) -> Option<&Member> {
        self.exact_in_org(self.exact_aliases(query), org)
            .or_else(|| self.exact_in_org(self.exact_names(query), org))
            .or_else(|| {
                self.partial_matches(query, org)
                    .first()
                    .map(|&entry| self.member(entry))
            })
    }

    pub(super) fn lookup(&self, query: &str, org: Option<&str>) -> Lookup<Member> {
        let aliased: Vec<usize> = self
            .exact_aliases(query)
            .iter()
            .copied()
            .filter(|&entry| self.in_org(entry, org))
            .collect();
        if aliased.is_empty() {
            self.settle(&self.partial_matches(query, org))
        } else {
            self.settle(&aliased)
        }
    }

    fn settle(&self, entries: &[usize]) -> Lookup<Member> {
        let mut seen = HashSet::new();
        let distinct: Vec<&Member> = entries
            .iter()
            .map(|&entry| self.member(entry))
            .filter(|member| seen.insert(member.channel_id.as_str()))
            .collect();
        let preferred: Vec<&Member> = distinct
            .iter()
            .copied()
            .filter(|member| member.org() == PREFERRED_ORG)
            .collect();
        match (distinct.as_slice(), preferred.as_slice()) {
            ([], _) => Lookup::NotFound,
            ([only], _) | (_, [only]) => Lookup::Found(candidate(only)),
            _ => Lookup::Ambiguous(
                distinct
                    .into_iter()
                    .take(MAX_AMBIGUOUS_CANDIDATES)
                    .map(candidate)
                    .collect(),
            ),
        }
    }

    pub(super) fn exact_name_members(&self, name: &str, org: Option<&str>) -> Vec<Member> {
        if name.is_empty() {
            return Vec::new();
        }
        self.exact_names(name)
            .iter()
            .filter(|&&entry| self.in_org(entry, org))
            .map(|&entry| candidate(self.member(entry)))
            .collect()
    }
}

fn candidate_name(member: &Member) -> &str {
    [&member.name, &member.name_ja, &member.channel_id]
        .into_iter()
        .find(|value| !value.is_empty())
        .map_or("", String::as_str)
}

pub(super) fn candidate(member: &Member) -> Member {
    Member {
        name: candidate_name(member).to_owned(),
        ..member.clone()
    }
}

fn append(target: &mut HashMap<String, Vec<usize>>, key: &str, entry: usize) {
    if key.is_empty() {
        return;
    }
    let entries = target.entry(key.to_owned()).or_default();
    if !entries.contains(&entry) {
        entries.push(entry);
    }
}
