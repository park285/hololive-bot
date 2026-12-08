mod group;
mod normalize;
mod snapshot;
#[cfg(test)]
mod tests;

use std::collections::HashMap;
use std::sync::{Arc, Mutex, PoisonError};

use hololive_shared::member::{self, Member, Roster};
use hololive_shared::privacylog;

use crate::officialidentity::Directory;
use snapshot::Snapshot;

pub use group::Group;
pub use normalize::{normalize_key, normalize_suffix, parse_name_with_org};

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Channel {
    pub id: String,
    pub name: String,
    pub org: String,
}

impl Channel {
    pub fn of_member(member: &Member) -> Self {
        Self {
            id: member.channel_id.clone(),
            name: display_name(member).to_owned(),
            org: member.org().to_owned(),
        }
    }
}

pub fn display_name(member: &Member) -> &str {
    [
        &member.short_korean_name,
        &member.name_ko,
        &member.name,
        &member.name_ja,
        &member.channel_id,
    ]
    .into_iter()
    .find(|name| !name.is_empty())
    .map_or("", String::as_str)
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Lookup<T> {
    Found(T),
    Ambiguous(Vec<Member>),
    NotFound,
}

#[derive(Debug)]
pub struct Matcher {
    directory: Arc<Directory>,
    snapshot: Mutex<Option<Arc<Snapshot>>>,
}

impl Matcher {
    pub const fn new(directory: Arc<Directory>) -> Self {
        Self {
            directory,
            snapshot: Mutex::new(None),
        }
    }

    async fn snapshot(&self) -> Result<Arc<Snapshot>, member::Error> {
        let roster = self.directory.roster().await?;
        let mut cached = self.snapshot.lock().unwrap_or_else(PoisonError::into_inner);
        if let Some(snapshot) = cached.as_ref()
            && snapshot.is_built_from(&roster)
        {
            return Ok(Arc::clone(snapshot));
        }
        let snapshot = Arc::new(Snapshot::new(roster));
        *cached = Some(Arc::clone(&snapshot));
        Ok(snapshot)
    }

    pub async fn find_best_match(&self, query: &str) -> Result<Option<Channel>, member::Error> {
        Ok(best_match(&*self.snapshot().await?, query))
    }

    pub async fn find_member_profile(&self, query: &str) -> Result<Lookup<Member>, member::Error> {
        Ok(member_profile(&*self.snapshot().await?, query))
    }

    pub async fn find_best_match_with_candidates(
        &self,
        query: &str,
    ) -> Result<Lookup<Channel>, member::Error> {
        Ok(match self.find_member_profile(query).await? {
            Lookup::Found(member) => Lookup::Found(Channel::of_member(&member)),
            Lookup::Ambiguous(members) => Lookup::Ambiguous(members),
            Lookup::NotFound => Lookup::NotFound,
        })
    }

    pub async fn member_by_channel_id(
        &self,
        channel_id: &str,
    ) -> Result<Option<Member>, member::Error> {
        Ok(self.directory.roster().await?.find(channel_id).cloned())
    }

    pub async fn member_display_names(
        &self,
        channel_ids: &[String],
    ) -> Result<HashMap<String, String>, member::Error> {
        Ok(display_names(&*self.snapshot().await?, channel_ids))
    }

    pub async fn find_group(&self, query: &str) -> Result<Option<Group>, member::Error> {
        let Some(target) = group::target(query) else {
            return Ok(None);
        };
        Ok(group::find(&*self.snapshot().await?, &target))
    }

    pub async fn roster(&self) -> Result<Arc<Roster>, member::Error> {
        self.directory.roster().await
    }
}

fn best_match(snapshot: &Snapshot, query: &str) -> Option<Channel> {
    let query_norm = normalize_suffix(query);
    let channel = snapshot.resolve(&query_norm, None).map(Channel::of_member);
    if channel.is_none() {
        tracing::debug!(
            query_token = %privacylog::pseudonym(&query_norm),
            "No match found in internal data"
        );
    }
    channel
}

fn member_profile(snapshot: &Snapshot, query: &str) -> Lookup<Member> {
    let (name, org) = parse_name_with_org(query);
    let name = normalize_suffix(name.trim());
    let mut candidates = snapshot.exact_name_members(&name, org.as_deref());
    if candidates.is_empty()
        && org.is_none()
        && let Some(aliased) = snapshot.ambiguous_alias(&name)
    {
        return Lookup::Ambiguous(aliased);
    }
    match candidates.len() {
        0 => snapshot
            .resolve(&name, org.as_deref())
            .map_or(Lookup::NotFound, |member| {
                Lookup::Found(snapshot::candidate(member))
            }),
        1 => Lookup::Found(candidates.swap_remove(0)),
        _ if org.is_none() => Lookup::Ambiguous(candidates),
        _ => Lookup::Found(candidates.swap_remove(0)),
    }
}

fn display_names(snapshot: &Snapshot, channel_ids: &[String]) -> HashMap<String, String> {
    channel_ids
        .iter()
        .filter_map(|channel_id| {
            snapshot
                .by_channel(channel_id)
                .map(|member| (channel_id.clone(), display_name(member).to_owned()))
        })
        .collect()
}
