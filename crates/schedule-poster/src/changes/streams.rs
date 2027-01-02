use std::collections::{BTreeSet, HashMap, HashSet};

use hololive_api_shared::scheduleposter::{
    MAX_POST_CHARS, OFFICIAL_POST_HEAD, OfficialStream, Post, PostStatus, PublishedSchedule,
    watch_url,
};
use hololive_shared::sha256::sha256;
use hololive_store::member::{Member, Roster};
use time::OffsetDateTime;

use super::super::config::Target;
use super::super::dates::{add_days, jst_clock, jst_midnight};
use super::super::service::Shared;
use super::super::text::rune_count;
use super::collect::{Collected, clean_post_text, display_name, one_line};
use super::{ChangeError, ENTRY_HEAD};
use crate::collab::{
    MAX_KOREAN_CAST, OTHERS_KO, cap_korean_cast, is_free_chat_text, normalize_inline,
    title_signals_multi_pov,
};

pub(super) mod cluster;
mod corrections;

use cluster::EntryRole;

const MAX_STREAM_TITLE_RUNES: usize = 200;
const MAX_STREAM_CAST: usize = 8;
const OFFICIAL_POST_MAX: i64 = 1_i64 << 60;

struct EntrySpec<'a> {
    role: EntryRole,
    starts_at: OffsetDateTime,
    title: &'a str,
    single_host: Option<&'a str>,
    channels: &'a [String],
    externals: &'a [String],
    target_channel: &'a str,
}

pub(super) fn is_official_anchor_id(id: i64, text: &str) -> bool {
    text.starts_with(OFFICIAL_POST_HEAD) && id <= OFFICIAL_POST_MAX
}

pub(super) fn is_official_guest_post(post: &Post) -> bool {
    is_official_anchor_id(post.id, &post.body)
}

pub(super) struct StreamCast<'a> {
    roster: &'a Roster,
    names: HashMap<&'a str, &'a str>,
}

impl<'a> StreamCast<'a> {
    pub(super) fn new(roster: &'a Roster) -> Self {
        let names = roster
            .members()
            .iter()
            .filter(|member| !member.channel_id.is_empty())
            .map(|member: &Member| {
                let name = if member.name_ja.is_empty() {
                    &member.name
                } else {
                    &member.name_ja
                };
                (member.channel_id.as_str(), name.as_str())
            })
            .collect();
        Self { roster, names }
    }

    pub(super) fn resolve(&self, name: &str) -> &str {
        self.roster.find(name).map_or_else(
            || self.roster.resolve(name).unwrap_or_default(),
            |member| member.channel_id.as_str(),
        )
    }

    pub(super) fn joins(&self, stream: &OfficialStream, channel_id: &str) -> bool {
        stream.channel_id == channel_id || self.guest(stream, channel_id)
    }

    fn guest(&self, stream: &OfficialStream, channel_id: &str) -> bool {
        stream.channel_id != channel_id
            && stream
                .guests
                .iter()
                .any(|name| self.resolve(name) == channel_id)
    }

    pub(super) fn resolved_channels(
        &self,
        with: &[&str],
        channel: Option<&str>,
        target_channel: &str,
    ) -> Vec<String> {
        let mut channels = vec![target_channel.to_owned()];
        for name in channel.into_iter().chain(with.iter().copied()) {
            let resolved = self.resolve(name);
            if !resolved.is_empty() && !channels.iter().any(|ch| ch == resolved) {
                channels.push(resolved.to_owned());
            }
        }
        channels
    }

    pub(super) fn cast_key_set(
        &self,
        with: &[&str],
        channel: Option<&str>,
        target_channel: &str,
    ) -> BTreeSet<String> {
        let mut keys = BTreeSet::new();
        for name in channel.into_iter().chain(with.iter().copied()) {
            let resolved = self.resolve(name);
            if resolved.is_empty() {
                let normalized = normalize_inline(name).to_lowercase();
                if !normalized.is_empty() {
                    keys.insert(format!("ext:{normalized}"));
                }
            } else if resolved != target_channel {
                keys.insert(format!("ch:{resolved}"));
            }
        }
        keys
    }

    pub(super) fn korean_place(&self, host_id: Option<&str>, target_channel: &str) -> String {
        let Some(host_id) = host_id.filter(|&id| !id.is_empty() && id != target_channel) else {
            return String::new();
        };
        self.roster
            .find(host_id)
            .map_or_default(|member| format!("{} 채널", member.display_name()))
    }

    pub(super) fn korean_with(
        &self,
        channels: &[String],
        externals: &[String],
        single_host: Option<&str>,
        target_channel: &str,
    ) -> Vec<String> {
        let mut names = Vec::new();
        let mut seen_ch = HashSet::new();
        if let Some(host_id) = single_host
            && host_id != target_channel
            && seen_ch.insert(host_id)
            && let Some(member) = self.roster.find(host_id)
        {
            names.push(member.display_name().to_owned());
        }
        let mut known: Vec<&str> = channels
            .iter()
            .map(String::as_str)
            .filter(|&id| id != target_channel && seen_ch.insert(id))
            .collect();
        known.sort_unstable();
        for id in known {
            if let Some(member) = self.roster.find(id) {
                names.push(member.display_name().to_owned());
            }
        }
        let mut ext: Vec<String> = externals
            .iter()
            .map(|name| normalize_inline(name))
            .filter(|name| !name.is_empty())
            .collect();
        ext.sort_unstable_by_key(|name| name.to_lowercase());
        ext.dedup_by(|a, b| a.to_lowercase() == b.to_lowercase());
        names.extend(ext);
        cap_korean_cast(&mut names);
        names
    }

    pub(super) fn korean_with_from_names(
        &self,
        with: &[&str],
        target_channel: &str,
    ) -> Vec<String> {
        let mut names = Vec::new();
        let mut seen_ch = HashSet::new();
        let mut seen_ext = HashSet::new();
        for &raw in with {
            if is_others_marker(raw) {
                if !names.iter().any(|item| item == OTHERS_KO) && names.len() < MAX_KOREAN_CAST {
                    names.push(OTHERS_KO.to_owned());
                }
                continue;
            }
            let resolved = self.resolve(raw);
            if resolved.is_empty() {
                let normalized = normalize_inline(raw);
                let key = normalized.to_lowercase();
                if !key.is_empty() && seen_ext.insert(key) && names.len() < MAX_KOREAN_CAST {
                    names.push(normalized);
                }
            } else if resolved != target_channel
                && seen_ch.insert(resolved)
                && let Some(member) = self.roster.find(resolved)
                && names.len() < MAX_KOREAN_CAST
            {
                names.push(member.display_name().to_owned());
            }
        }
        cap_korean_cast(&mut names);
        names
    }

    pub(super) fn stream_entry(&self, stream: &OfficialStream, channel_id: &str) -> String {
        let hosts = stream.channel_id == channel_id;
        let single_host =
            (!hosts && !stream.channel_id.is_empty() && !title_signals_multi_pov(&stream.title))
                .then_some(stream.channel_id.as_str());
        let mut channels = Vec::new();
        let mut externals = Vec::new();
        if !stream.channel_id.is_empty() && stream.channel_id != channel_id {
            channels.push(stream.channel_id.clone());
        }
        for guest in &stream.guests {
            let resolved = self.resolve(guest);
            if resolved.is_empty() {
                let shown = display_name(guest);
                if !shown.is_empty() {
                    externals.push(shown);
                }
            } else if resolved != channel_id && !channels.iter().any(|ch| ch == resolved) {
                channels.push(resolved.to_owned());
            }
        }
        let role = if hosts {
            EntryRole::Host
        } else {
            EntryRole::Guest
        };
        self.format_entry(&EntrySpec {
            role,
            starts_at: stream.starts_at,
            title: &stream.title,
            single_host,
            channels: &channels,
            externals: &externals,
            target_channel: channel_id,
        })
    }

    pub(super) fn cluster_entry(
        &self,
        cluster: &cluster::StreamCluster<'_>,
        starts_at: OffsetDateTime,
        title: &str,
        target_channel: &str,
    ) -> String {
        self.format_entry(&EntrySpec {
            role: EntryRole::Guest,
            starts_at,
            title,
            single_host: cluster.single_host(),
            channels: &cluster.participant_channels,
            externals: &cluster.external_guests,
            target_channel,
        })
    }

    fn format_entry(&self, spec: &EntrySpec<'_>) -> String {
        let mut entry = format!(
            "{ENTRY_HEAD}{}):\nStart: {} JST\nTitle: {}",
            spec.role.as_str(),
            jst_clock(spec.starts_at),
            one_line(spec.title, MAX_STREAM_TITLE_RUNES)
        );
        let mut with = Vec::new();
        let mut listed = HashSet::new();
        if let Some(host_id) = spec.single_host
            && host_id != spec.target_channel
            && let Some(&host_name) = self.names.get(host_id)
            && !host_name.is_empty()
        {
            entry.push_str("\nChannel: ");
            entry.push_str(host_name);
            with.push(host_name.to_owned());
            listed.insert(host_id);
        }
        let mut known: Vec<&str> = spec
            .channels
            .iter()
            .map(String::as_str)
            .filter(|&id| id != spec.target_channel && listed.insert(id))
            .collect();
        known.sort_unstable();
        for id in known {
            if let Some(&shown) = self.names.get(id) {
                let shown = display_name(shown);
                if !shown.is_empty() {
                    with.push(shown);
                }
            }
        }
        let mut ext: Vec<String> = spec
            .externals
            .iter()
            .map(|name| display_name(name))
            .filter(|name| !name.is_empty())
            .collect();
        ext.sort_unstable_by_key(|name| name.to_lowercase());
        ext.dedup_by(|a, b| a.to_lowercase() == b.to_lowercase());
        with.extend(ext);
        if with.len() > MAX_STREAM_CAST {
            let rest = with.len() - MAX_STREAM_CAST;
            with.truncate(MAX_STREAM_CAST);
            with.push(format!("and {rest} others"));
        }
        if !with.is_empty() {
            entry.push_str("\nWith: ");
            entry.push_str(&with.join(", "));
        }
        entry
    }
}

fn is_others_marker(raw: &str) -> bool {
    let trimmed = raw.trim();
    trimmed
        .strip_prefix("and ")
        .and_then(|rest| rest.strip_suffix(" others"))
        .is_some_and(|count| !count.is_empty() && count.bytes().all(|b| b.is_ascii_digit()))
}

impl Shared {
    async fn linked_streams(
        &self,
        collected: &Collected,
    ) -> Result<HashMap<String, OfficialStream>, ChangeError> {
        let mut linked: Vec<String> = collected.videos.values().flatten().cloned().collect();
        if linked.is_empty() {
            return Ok(HashMap::new());
        }
        linked.sort();
        linked.dedup();
        self.store
            .official_streams(&linked)
            .await
            .map_err(|e| ChangeError::failed("load official streams for schedule poster posts", e))
    }

    pub(super) async fn official_posts(
        &self,
        target: &Target,
        schedule: &PublishedSchedule,
    ) -> Result<Vec<Post>, ChangeError> {
        let now = self.now();
        let until = week_until(schedule);
        let videos = self
            .store
            .official_guest_videos(now, until)
            .await
            .map_err(|e| ChangeError::failed("list official collabs for schedule poster", e))?;
        let mut streams = self
            .store
            .official_streams(&videos)
            .await
            .map_err(|e| ChangeError::failed("load official collabs for schedule poster", e))?;
        let own_upcoming = self
            .store
            .target_upcoming_streams(&target.channel_id, now, until)
            .await
            .map_err(|e| ChangeError::failed("load target upcoming streams", e))?;
        let roster = self
            .roster()
            .map_err(|e| ChangeError::failed("load members for official collabs", e))?;
        let cast = StreamCast::new(&roster);
        let entries_by_video: HashMap<String, String> = streams
            .values()
            .filter(|stream| {
                stream.starts_at > now
                    && stream.starts_at < until
                    && !is_free_chat_text(&stream.topic_id, &stream.title)
                    && cast.joins(stream, &target.channel_id)
            })
            .map(|stream| {
                (
                    stream.video_id.clone(),
                    cast.stream_entry(stream, &target.channel_id),
                )
            })
            .collect();
        for stream in own_upcoming {
            streams.entry(stream.video_id.clone()).or_insert(stream);
        }
        let clusters = cluster::build_clusters(&streams, &target.channel_id, &cast, now, until);
        let mut posts = corrections::reconcile(
            &self.store,
            schedule,
            &target.channel_id,
            &clusters,
            &entries_by_video,
            &cast,
            now,
        )
        .await?;
        posts.sort_by_key(|post| post.id);
        Ok(posts)
    }

    pub(super) async fn attach_streams(
        &self,
        target: &Target,
        schedule: &PublishedSchedule,
        collected: &mut Collected,
    ) -> Result<(), ChangeError> {
        let streams = self.linked_streams(collected).await?;
        if streams.is_empty() {
            return Ok(());
        }
        let roster = self
            .roster()
            .map_err(|e| ChangeError::failed("load members for official streams", e))?;
        let cast = StreamCast::new(&roster);
        let until = week_until(schedule);
        for post in &mut collected.posts {
            let videos = collected.videos.get(&post.id).into_iter().flatten();
            for stream in videos.filter_map(|id| streams.get(id)) {
                if stream.starts_at <= post.posted_at
                    || stream.starts_at >= until
                    || is_free_chat_text(&stream.topic_id, &stream.title)
                    || !cast.joins(stream, &target.channel_id)
                {
                    continue;
                }
                let text = cast.stream_entry(stream, &target.channel_id);
                if rune_count(&post.body) + 2 + rune_count(&text) <= MAX_POST_CHARS {
                    post.body.push_str("\n\n");
                    post.body.push_str(&text);
                }
            }
        }
        Ok(())
    }
}

fn week_until(schedule: &PublishedSchedule) -> OffsetDateTime {
    jst_midnight(add_days(schedule.week.end(), 1))
}

pub(super) fn official_post(
    stream: &OfficialStream,
    entry: &str,
    now: OffsetDateTime,
) -> Option<Post> {
    let url = watch_url(&stream.video_id)?;
    let key = format!(
        "official_guest:{}:{}",
        stream.video_id,
        jst_clock(stream.starts_at)
    );
    let digest = sha256(key.as_bytes());
    let (head, _) = digest.split_first_chunk::<8>()?;
    let head = u64::from_be_bytes(*head) >> 4;
    Some(Post {
        id: i64::try_from(head).ok()? + 1,
        posted_at: now,
        body: clean_post_text(
            &format!("{OFFICIAL_POST_HEAD}{url}\n\n{entry}"),
            MAX_POST_CHARS,
        ),
        status: PostStatus::Unjudged,
        kind: None,
        created_at: now,
        matched: None,
    })
}
