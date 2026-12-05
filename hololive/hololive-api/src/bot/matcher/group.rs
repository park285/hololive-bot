use std::collections::HashSet;

use hololive_shared::member::Member;

use super::normalize::{normalize_key, normalize_suffix};
use super::snapshot::Snapshot;

const ALIASES: [(&str, &str); 34] = [
    ("아소비", "ASOBI★MAWARI-TAI!"),
    ("아소비대", "ASOBI★MAWARI-TAI!"),
    ("아소비타이", "ASOBI★MAWARI-TAI!"),
    ("아소비마와리타이", "ASOBI★MAWARI-TAI!"),
    ("리글로스", "ReGLOSS"),
    ("리글", "ReGLOSS"),
    ("플로글로우", "FLOW GLOW"),
    ("플로우글로우", "FLOW GLOW"),
    ("플글", "FLOW GLOW"),
    ("holox", "비밀결사 holoX"),
    ("홀록스", "비밀결사 holoX"),
    ("홀로엑스", "비밀결사 holoX"),
    ("어드벤트", "Advent"),
    ("저스티스", "Justice"),
    ("미스", "Myth"),
    ("프로미스", "Promise"),
    ("0기생", "홀로라이브 0기생"),
    ("0기", "홀로라이브 0기생"),
    ("1기생", "홀로라이브 1기생"),
    ("1기", "홀로라이브 1기생"),
    ("2기생", "홀로라이브 2기생"),
    ("2기", "홀로라이브 2기생"),
    ("3기생", "홀로라이브 3기생"),
    ("3기", "홀로라이브 3기생"),
    ("4기생", "홀로라이브 4기생"),
    ("4기", "홀로라이브 4기생"),
    ("5기생", "홀로라이브 5기생"),
    ("5기", "홀로라이브 5기생"),
    ("게이머즈", "홀로라이브 게이머즈"),
    ("홀로게이머즈", "홀로라이브 게이머즈"),
    ("gamers", "홀로라이브 게이머즈"),
    ("에리어15", "AREA15"),
    ("홀로로", "holoro"),
    ("홀로히어로", "holoh3ro"),
];

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Group {
    pub name: String,
    pub members: Vec<Member>,
}

impl Group {
    pub fn channel_ids(&self) -> Vec<&str> {
        self.members
            .iter()
            .map(|member| member.channel_id.as_str())
            .collect()
    }
}

pub(super) fn target(query: &str) -> Option<String> {
    let target = normalize_key(query);
    if target.is_empty() {
        return None;
    }
    Some(
        ALIASES
            .iter()
            .find(|(alias, _)| *alias == target)
            .map_or(target, |(_, unit)| normalize_key(unit)),
    )
}

#[derive(Default)]
struct Collected {
    seen: HashSet<String>,
    members: Vec<Member>,
}

impl Collected {
    fn add(&mut self, member: &Member) {
        if !member.is_graduated && self.seen.insert(member.channel_id.clone()) {
            self.members.push(super::snapshot::candidate(member));
        }
    }
}

pub(super) fn find(snapshot: &Snapshot, target: &str) -> Option<Group> {
    let mut collected = Collected::default();
    let mut name: Option<&str> = None;
    for index in 0..snapshot.entries.len() {
        let member = snapshot.member(index);
        if let Some(unit) = member
            .units
            .iter()
            .find(|unit| normalize_key(unit) == target)
        {
            name.get_or_insert(unit);
            collected.add(member);
        }
    }
    let name = name.filter(|_| !collected.members.is_empty())?.to_owned();
    let unit_term = normalize_suffix(&name);
    for &entry in snapshot
        .exact_names(&unit_term)
        .iter()
        .chain(snapshot.exact_aliases(&unit_term))
    {
        collected.add(snapshot.member(entry));
    }
    let mut members = collected.members;
    members.sort_by_key(|member| member.id);
    Some(Group { name, members })
}
