use std::collections::HashMap;
use std::future::{self, Future};
use std::sync::Arc;

use hololive_shared::member::{self, Member, Roster};
use hololive_shared::postgres::Error as PgError;

use super::MemberLookup;
use crate::matcher::{self, Group, Lookup};

pub struct FakeLookup {
    roster: Arc<Roster>,
    groups: HashMap<String, Group>,
    display_names_error: Option<member::Error>,
}

impl FakeLookup {
    pub fn new(members: Vec<Member>) -> Self {
        Self {
            roster: Arc::new(Roster::new(members)),
            groups: HashMap::new(),
            display_names_error: None,
        }
    }

    #[must_use]
    pub fn with_group(mut self, query: &str, group: Group) -> Self {
        self.groups.insert(query.trim().to_owned(), group);
        self
    }

    #[must_use]
    pub fn with_display_names_error(mut self) -> Self {
        self.display_names_error = Some(member::Error::Query(PgError::PoolClosed));
        self
    }
}

impl MemberLookup for FakeLookup {
    fn find_member_profile(
        &self,
        query: &str,
    ) -> impl Future<Output = Result<Lookup<Member>, member::Error>> + Send {
        let trimmed = query.trim();
        let matches: Vec<Member> = self
            .roster
            .members()
            .iter()
            .filter(|member| {
                [
                    member.name.as_str(),
                    member.name_ko.as_str(),
                    member.short_korean_name.as_str(),
                    member.name_ja.as_str(),
                ]
                .into_iter()
                .chain(member.aliases.iter())
                .any(|candidate| !candidate.is_empty() && candidate.contains(trimmed))
            })
            .cloned()
            .collect();
        let outcome = match matches.len() {
            0 => Lookup::NotFound,
            1 => Lookup::Found(matches.into_iter().next().expect("one member")),
            _ => Lookup::Ambiguous(matches),
        };
        future::ready(Ok(outcome))
    }

    fn member_by_channel_id(
        &self,
        channel_id: &str,
    ) -> impl Future<Output = Result<Option<Member>, member::Error>> + Send {
        future::ready(Ok(self.roster.find(channel_id).cloned()))
    }

    fn find_group(
        &self,
        query: &str,
    ) -> impl Future<Output = Result<Option<Group>, member::Error>> + Send {
        future::ready(Ok(self.groups.get(query.trim()).cloned()))
    }

    fn member_display_names(
        &self,
        channel_ids: &[String],
    ) -> impl Future<Output = Result<HashMap<String, String>, member::Error>> + Send {
        if self.display_names_error.is_some() {
            return future::ready(Err(member::Error::Query(PgError::PoolClosed)));
        }
        let mut names = HashMap::new();
        for channel_id in channel_ids {
            if let Some(member) = self.roster.find(channel_id) {
                names.insert(channel_id.clone(), matcher::display_name(member).to_owned());
            }
        }
        future::ready(Ok(names))
    }

    fn roster(&self) -> impl Future<Output = Result<Arc<Roster>, member::Error>> + Send {
        future::ready(Ok(Arc::clone(&self.roster)))
    }
}
