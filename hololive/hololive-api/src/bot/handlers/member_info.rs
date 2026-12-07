use std::collections::{BTreeMap, HashMap, HashSet};

use hololive_shared::member::Member;

use super::error::HandlerError;
use super::ports::MemberLookup;
use super::reply::{DispatchContext, ReplySink};
use crate::bot::formatter::{DirectoryEntry, DirectoryGroup};
use crate::bot::matcher::{normalize_suffix, parse_name_with_org};
use crate::bot::messaging::ErrorKey;

const DEFAULT_DIRECTORY_GROUP: &str = "기타";

const PREFERRED_DIRECTORY_ORDER: [&str; 19] = [
    "Advent",
    "FLOW GLOW",
    "Justice",
    "Myth",
    "Promise",
    "ReGLOSS",
    "비밀결사 holoX",
    "홀로라이브 0기생",
    "홀로라이브 1기생",
    "홀로라이브 2기생",
    "홀로라이브 3기생",
    "홀로라이브 4기생",
    "홀로라이브 5기생",
    "홀로라이브 게이머즈",
    "AREA15",
    "holoro",
    "holoh3ro",
    "holoAN",
    "mekPark",
];

pub struct MemberInfoHandler<L> {
    lookup: L,
}

impl<L: MemberLookup> MemberInfoHandler<L> {
    pub const fn new(lookup: L) -> Self {
        Self { lookup }
    }

    pub async fn execute<R: ReplySink>(
        &self,
        ctx: &DispatchContext<'_, R>,
        raw_query: &str,
    ) -> Result<(), HandlerError> {
        let query = raw_query.trim();
        if query.is_empty() {
            return self.render_directory(ctx).await;
        }
        self.lookup_and_reply(ctx, query).await
    }

    async fn lookup_and_reply<R: ReplySink>(
        &self,
        ctx: &DispatchContext<'_, R>,
        query: &str,
    ) -> Result<(), HandlerError> {
        let roster = self.lookup.roster().await?;
        let matches = info_candidates(roster.members(), query);
        match matches.len() {
            0 => {
                let message = ctx.reply().member_not_found(query).await;
                ctx.send_message(&message).await?;
            }
            1 => self.send_profile(ctx, matches[0]).await?,
            _ => {
                let owned: Vec<Member> = matches.into_iter().cloned().collect();
                let message = ctx.reply().ambiguous_members(&owned, "정보").await;
                ctx.send_message(&message).await?;
            }
        }
        Ok(())
    }

    async fn send_profile<R: ReplySink>(
        &self,
        ctx: &DispatchContext<'_, R>,
        member: &Member,
    ) -> Result<(), HandlerError> {
        let reply = ctx.reply();
        let body = reply.member_info(member).await;
        if body.is_empty() {
            ctx.send_error(ErrorKey::MemberProfileBuildFailed).await?;
            return Ok(());
        }
        let message = if member.is_graduated {
            format!("{}{}", reply.graduated_member_warning(), body)
        } else {
            body
        };
        ctx.send_message(&message).await?;
        Ok(())
    }

    async fn render_directory<R: ReplySink>(
        &self,
        ctx: &DispatchContext<'_, R>,
    ) -> Result<(), HandlerError> {
        let roster = self.lookup.roster().await?;
        let active: Vec<&Member> = roster
            .members()
            .iter()
            .filter(|member| !member.is_graduated)
            .collect();
        if active.is_empty() {
            ctx.send_error(ErrorKey::NoMemberInfoFound).await?;
            return Ok(());
        }
        let buckets = build_group_entries(&active);
        if buckets.is_empty() {
            ctx.send_error(ErrorKey::NoMemberInfoFound).await?;
            return Ok(());
        }
        let ordered = sort_groups(buckets);
        let total = i64::try_from(active.len()).unwrap_or(i64::MAX);
        let message = ctx.reply().member_directory(&ordered, total).await;
        if message.trim().is_empty() {
            ctx.send_error(ErrorKey::CannotDisplayMemberInfo).await?;
            return Ok(());
        }
        ctx.send_message(&message).await?;
        Ok(())
    }
}

type GroupBuckets = HashMap<String, BTreeMap<String, DirectoryEntry>>;

fn build_group_entries(members: &[&Member]) -> GroupBuckets {
    let mut buckets: GroupBuckets = HashMap::new();
    for member in members {
        let entry = DirectoryEntry {
            primary_name: primary_member_name(member).to_owned(),
            secondary_name: member.name.clone(),
        };
        for group in directory_groups_for_member(member) {
            buckets
                .entry(group)
                .or_default()
                .insert(member.name.clone(), entry.clone());
        }
    }
    buckets
}

fn directory_groups_for_member(member: &Member) -> Vec<String> {
    if !member.units.is_empty() {
        return member.units.clone();
    }
    if member.org == "mekPark" {
        return vec!["mekPark".to_owned()];
    }
    if !member.org.is_empty() {
        return vec![format!("{} (기수 미등록)", member.org)];
    }
    vec![DEFAULT_DIRECTORY_GROUP.to_owned()]
}

fn sort_groups(mut buckets: GroupBuckets) -> Vec<DirectoryGroup> {
    let mut ordered = Vec::with_capacity(buckets.len());
    let mut used = HashSet::new();
    for group_name in PREFERRED_DIRECTORY_ORDER {
        if let Some(entries) = buckets.remove(group_name) {
            ordered.push(build_directory_group(group_name.to_owned(), entries));
            used.insert(group_name);
        }
    }
    let mut remaining: Vec<String> = buckets
        .keys()
        .filter(|name| !used.contains(name.as_str()))
        .cloned()
        .collect();
    remaining.sort_unstable();
    for name in remaining {
        if let Some(entries) = buckets.remove(&name) {
            ordered.push(build_directory_group(name, entries));
        }
    }
    ordered
}

fn build_directory_group(
    group_name: String,
    entries: BTreeMap<String, DirectoryEntry>,
) -> DirectoryGroup {
    let mut members: Vec<DirectoryEntry> = entries.into_values().collect();
    members.sort_by(|left, right| left.primary_name.cmp(&right.primary_name));
    DirectoryGroup {
        group_name,
        members,
    }
}

pub fn primary_member_name(member: &Member) -> &str {
    let korean = member.name_ko.trim();
    if korean.is_empty() {
        &member.name
    } else {
        korean
    }
}

fn info_candidates<'a>(members: &'a [Member], query: &str) -> Vec<&'a Member> {
    let (name, org) = parse_name_with_org(query);
    let normalized = normalize_info_term(name);
    if normalized.is_empty() {
        return Vec::new();
    }
    let mut best_rank = 0u8;
    let mut matches = Vec::new();
    for member in members {
        if org
            .as_deref()
            .is_some_and(|filter| !member.org.eq_ignore_ascii_case(filter))
        {
            continue;
        }
        let rank = info_match_rank(member, &normalized);
        if rank == 0 || rank < best_rank {
            continue;
        }
        if rank > best_rank {
            matches.clear();
            best_rank = rank;
        }
        matches.push(member);
    }
    matches
}

fn info_match_rank(member: &Member, query: &str) -> u8 {
    let mut rank = 0u8;
    for name in [&member.name, &member.name_ko, &member.name_ja] {
        let normalized = normalize_info_term(name);
        if normalized == query {
            return 4;
        }
        if !normalized.is_empty() && normalized.contains(query) {
            rank = 2;
        }
    }
    for alias in member.aliases.iter() {
        let normalized = normalize_info_term(alias);
        if normalized == query {
            return 3;
        }
        if rank == 0 && !normalized.is_empty() && normalized.contains(query) {
            rank = 1;
        }
    }
    rank
}

fn normalize_info_term(value: &str) -> String {
    normalize_suffix(value)
        .split_whitespace()
        .collect::<Vec<_>>()
        .join(" ")
}
