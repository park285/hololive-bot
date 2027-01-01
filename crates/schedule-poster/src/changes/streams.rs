use std::collections::{HashMap, HashSet};
use std::sync::LazyLock;

use hololive_api_shared::scheduleposter::{
    MAX_POST_CHARS, OFFICIAL_POST_HEAD, OfficialStream, Post, PostStatus, PublishedSchedule,
    watch_url,
};
use hololive_shared::sha256::sha256;
use hololive_store::member::{Member, Roster};
use regex::Regex;
use time::OffsetDateTime;

use super::super::config::Target;
use super::super::dates::{add_days, jst_clock, jst_midnight};
use super::super::service::Shared;
use super::super::text::rune_count;
use super::collect::{Collected, clean_post_text, display_name, one_line};
use super::{ChangeError, ChangesLoop, ENTRY_HEAD, JudgeKey};

mod corrections;

const MAX_POST_VIDEOS: usize = 3;
const MAX_STREAM_TITLE_RUNES: usize = 200;
const MAX_STREAM_CAST: usize = 8;

static VIDEO_LINK: LazyLock<Regex> = LazyLock::new(|| {
    Regex::new(r"(?:youtube\.com/(?:live/|watch\?(?:[^\t\n\x0C\r #]*&)?v=)|youtu\.be/)([A-Za-z0-9_-]{11})(?:[^A-Za-z0-9_-]|$)")
        .expect("video link pattern compiles")
});

#[derive(Clone, Debug, PartialEq, Eq)]
pub(super) struct GuestMention {
    channel_id: String,
    post: Post,
}

pub(super) fn linked_videos(texts: &[&str]) -> Vec<String> {
    let mut ids: Vec<String> = Vec::new();
    for text in texts {
        for captures in VIDEO_LINK.captures_iter(text) {
            let id = &captures[1];
            if ids.len() < MAX_POST_VIDEOS && !ids.iter().any(|kept| kept == id) {
                ids.push(id.to_owned());
            }
        }
    }
    ids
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

    fn resolve(&self, name: &str) -> &str {
        self.roster.find(name).map_or_else(
            || self.roster.resolve(name).unwrap_or_default(),
            |member| member.channel_id.as_str(),
        )
    }

    fn joins(&self, stream: &OfficialStream, channel_id: &str) -> bool {
        stream.channel_id == channel_id || self.guest(stream, channel_id)
    }

    fn guest(&self, stream: &OfficialStream, channel_id: &str) -> bool {
        stream.channel_id != channel_id
            && stream
                .guests
                .iter()
                .any(|name| self.resolve(name) == channel_id)
    }

    pub(super) fn stream_entry(&self, stream: &OfficialStream, channel_id: &str) -> String {
        let hosts = stream.channel_id == channel_id;
        let host = self
            .names
            .get(stream.channel_id.as_str())
            .copied()
            .unwrap_or_default();
        let role = if hosts { "the host" } else { "a guest" };
        let mut entry = format!(
            "{ENTRY_HEAD}{role}):\nStart: {} JST\nTitle: {}",
            jst_clock(stream.starts_at),
            one_line(&stream.title, MAX_STREAM_TITLE_RUNES)
        );
        let mut with = Vec::with_capacity(stream.guests.len() + 1);
        if !hosts && !host.is_empty() {
            entry.push_str("\nChannel: ");
            entry.push_str(host);
            with.push(host.to_owned());
        }
        let mut listed = HashSet::new();
        for name in &stream.guests {
            let guest = self.resolve(name);
            let known = !guest.is_empty();
            if guest == channel_id || known && (guest == stream.channel_id || !listed.insert(guest))
            {
                continue;
            }
            let shown = self.names.get(name.as_str()).copied().unwrap_or(name);
            let shown = display_name(shown);
            if !shown.is_empty() {
                with.push(shown);
            }
        }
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

impl Shared {
    fn stream_audience(
        &self,
        stream: &OfficialStream,
        target: &Target,
        cast: &StreamCast<'_>,
    ) -> Vec<String> {
        let mut audience = vec![target.channel_id.clone()];
        for name in &stream.guests {
            let channel_id = cast.resolve(name);
            let watched = self
                .config
                .targets
                .iter()
                .any(|other| other.channel_id == channel_id);
            if channel_id.is_empty()
                || channel_id == stream.channel_id
                || audience.iter().any(|kept| kept == channel_id)
                || !watched
            {
                continue;
            }
            audience.push(channel_id.to_owned());
        }
        audience
    }

    fn stream_entries(
        &self,
        post: &Post,
        streams: &[&OfficialStream],
        target: &Target,
        cast: &StreamCast<'_>,
        until: OffsetDateTime,
    ) -> Vec<(String, String)> {
        let mut entries: Vec<(String, String)> = Vec::new();
        for stream in streams {
            if stream.starts_at <= post.posted_at || !cast.joins(stream, &target.channel_id) {
                continue;
            }
            for channel_id in self.stream_audience(stream, target, cast) {
                if channel_id == target.channel_id && stream.starts_at >= until {
                    continue;
                }
                let text = cast.stream_entry(stream, &channel_id);
                add_entry(&mut entries, channel_id, text);
            }
        }
        entries
    }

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
        let streams = self
            .store
            .official_streams(&videos)
            .await
            .map_err(|e| ChangeError::failed("load official collabs for schedule poster", e))?;
        let roster = self
            .roster()
            .map_err(|e| ChangeError::failed("load members for official collabs", e))?;
        let cast = StreamCast::new(&roster);
        let mut posts = Vec::new();
        let mut entries = HashSet::new();
        for stream in streams.values() {
            if stream.starts_at <= now
                || stream.starts_at >= until
                || !cast.joins(stream, &target.channel_id)
            {
                continue;
            }
            let entry = cast.stream_entry(stream, &target.channel_id);
            if stream.channel_id != target.channel_id
                && let Some(post) = official_post(stream, &entry, now)
            {
                posts.push(post);
            }
            entries.insert(entry);
        }
        corrections::reconcile(&self.store, schedule, &posts, &entries, now).await?;
        posts.sort_by_key(|post| post.id);
        Ok(posts)
    }

    pub(super) async fn attach_streams(
        &self,
        target: &Target,
        schedule: &PublishedSchedule,
        collected: &mut Collected,
    ) -> Result<HashMap<i64, Vec<GuestMention>>, ChangeError> {
        let mut mentions: HashMap<i64, Vec<GuestMention>> = HashMap::new();
        let streams = self.linked_streams(collected).await?;
        if streams.is_empty() {
            return Ok(mentions);
        }
        let roster = self
            .roster()
            .map_err(|e| ChangeError::failed("load members for official streams", e))?;
        let cast = StreamCast::new(&roster);
        let author = if collected.author.is_empty() {
            "another streamer"
        } else {
            collected.author.as_str()
        };
        let until = week_until(schedule);
        for post in &mut collected.posts {
            let videos = collected.videos.get(&post.id).into_iter().flatten();
            let linked: Vec<_> = videos.filter_map(|id| streams.get(id)).collect();
            for (channel_id, text) in self.stream_entries(post, &linked, target, &cast, until) {
                route_entry(&mut mentions, post, channel_id, &text, target, author);
            }
        }
        Ok(mentions)
    }
}

fn week_until(schedule: &PublishedSchedule) -> OffsetDateTime {
    jst_midnight(add_days(schedule.week.end(), 1))
}

fn official_post(stream: &OfficialStream, entry: &str, now: OffsetDateTime) -> Option<Post> {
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

fn add_entry(entries: &mut Vec<(String, String)>, channel_id: String, text: String) {
    if let Some((_, entry)) = entries.iter_mut().find(|(kept, _)| *kept == channel_id) {
        entry.push_str("\n\n");
        entry.push_str(&text);
    } else {
        entries.push((channel_id, text));
    }
}

fn route_entry(
    mentions: &mut HashMap<i64, Vec<GuestMention>>,
    post: &mut Post,
    channel_id: String,
    text: &str,
    target: &Target,
    author: &str,
) {
    if channel_id != target.channel_id {
        let body = format!("Post by {author} about a stream this streamer joins.\n\n{text}");
        let mut mention = post.clone();
        mention.body = clean_post_text(&body, MAX_POST_CHARS);
        mentions.entry(post.id).or_default().push(GuestMention {
            channel_id,
            post: mention,
        });
    } else if rune_count(&post.body) + 2 + rune_count(text) <= MAX_POST_CHARS {
        post.body.push_str("\n\n");
        post.body.push_str(text);
    }
}

impl ChangesLoop {
    pub(super) fn stage_mentions(
        &mut self,
        channel_id: &str,
        mentions: HashMap<i64, Vec<GuestMention>>,
    ) {
        for (post_id, items) in mentions.into_iter().filter(|(_, items)| !items.is_empty()) {
            self.staged.insert(
                JudgeKey {
                    channel_id: channel_id.to_owned(),
                    post_id,
                },
                items,
            );
        }
    }

    pub(super) fn promote_mentions(&mut self, channel_id: &str, post_id: i64) {
        let key = JudgeKey {
            channel_id: channel_id.to_owned(),
            post_id,
        };
        for mention in self.staged.remove(&key).unwrap_or_default() {
            self.mentions
                .entry(mention.channel_id)
                .or_default()
                .insert(mention.post.id, mention.post);
        }
    }

    pub(super) fn discard_mentions(&mut self, channel_id: &str, post_id: i64) {
        self.staged.remove(&JudgeKey {
            channel_id: channel_id.to_owned(),
            post_id,
        });
    }

    pub(super) fn drop_mentions_before(&mut self, cutoff: OffsetDateTime) {
        for posts in self.mentions.values_mut() {
            posts.retain(|_, post| post.posted_at >= cutoff);
        }
        self.mentions.retain(|_, posts| !posts.is_empty());
        self.staged.retain(|_, items| {
            items
                .first()
                .is_some_and(|item| item.post.posted_at >= cutoff)
        });
    }

    pub(super) fn mentions_for(&self, channel_id: &str) -> Vec<Post> {
        let mut posts: Vec<Post> = self
            .mentions
            .get(channel_id)
            .map_or_else(Vec::new, |posts| posts.values().cloned().collect());
        posts.sort_by_key(|post| (post.posted_at, post.id));
        posts
    }
}
