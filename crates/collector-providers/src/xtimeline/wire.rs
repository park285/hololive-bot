use hololive_model::contracts::xtimeline::{Author, Post, Quote};
use hololive_shared::rfc3339::Timestamp;
use serde::Deserialize;
use serde::de::IgnoredAny;
use thiserror::Error;
use time::macros::format_description;
use time::{OffsetDateTime, UtcOffset};

#[cfg(test)]
mod tests;

const SHORT_LINK_CHARS: usize = 10;
const SHORT_LINKS: [&str; 2] = ["https://t.co/", "http://t.co/"];
const PERMALINKS: [&str; 2] = [
    "https://x.com/i/web/status/",
    "https://twitter.com/i/web/status/",
];
const ENTITIES: [(&str, &str); 5] = [
    ("&#34;", "\""),
    ("&#39;", "'"),
    ("&lt;", "<"),
    ("&gt;", ">"),
    ("&amp;", "&"),
];

#[derive(Debug, Error)]
pub enum DecodeError {
    #[error("X timeline document is not JSON")]
    Json(#[source] serde_json::Error),
    #[error("X timeline document has no timeline (codes {0:?})")]
    Missing(Vec<i64>),
    #[error("X timeline post is malformed: {0}")]
    Post(&'static str),
}

#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct Page {
    pub posts: Vec<Post>,
    pub entries: usize,
    pub newest_entry: Option<u64>,
    pub oldest_entry: Option<u64>,
    pub reach: Option<Timestamp>,
    pub bottom: Option<String>,
}

#[derive(Deserialize)]
struct Document {
    data: Option<Data>,
    #[serde(default)]
    errors: Vec<ApiError>,
}

impl Document {
    fn codes(&self) -> Vec<i64> {
        self.errors.iter().filter_map(|error| error.code).collect()
    }
}

#[derive(Deserialize)]
struct ApiError {
    code: Option<i64>,
}

#[derive(Deserialize)]
struct Data {
    user_result_by_rest_id: Option<UserResult>,
}

#[derive(Deserialize)]
struct UserResult {
    result: Option<User>,
}

#[derive(Deserialize)]
struct User {
    profile_timeline_v2: Option<Holder>,
}

#[derive(Deserialize)]
struct Holder {
    timeline: Option<Timeline>,
}

#[derive(Deserialize)]
struct Timeline {
    #[serde(default)]
    instructions: Vec<Instruction>,
}

#[derive(Deserialize)]
struct Instruction {
    #[serde(rename = "__typename", default)]
    kind: String,
    #[serde(default)]
    entries: Vec<Entry>,
    entry: Option<Entry>,
}

#[derive(Deserialize)]
struct Entry {
    content: Option<Content>,
}

#[derive(Deserialize)]
struct Content {
    #[serde(rename = "__typename", default)]
    kind: String,
    #[serde(rename = "content")]
    item: Option<Item>,
    #[serde(default)]
    items: Vec<ModuleItem>,
    cursor_type: Option<String>,
    value: Option<String>,
}

#[derive(Deserialize)]
struct ModuleItem {
    item: Option<ModuleEntry>,
}

#[derive(Deserialize)]
struct ModuleEntry {
    content: Option<Item>,
}

#[derive(Deserialize)]
struct Item {
    tweet_results: Option<TweetResults>,
}

#[derive(Deserialize)]
struct TweetResults {
    result: Option<Tweet>,
}

#[derive(Deserialize)]
struct Tweet {
    #[serde(rename = "__typename", default)]
    kind: String,
    rest_id: Option<String>,
    core: Option<Core>,
    legacy: Option<Legacy>,
    #[serde(rename = "note_tweet")]
    note: Option<NoteTweet>,
    quoted_tweet_results: Option<Box<TweetResults>>,
    #[serde(rename = "tweet")]
    visible: Option<Box<Self>>,
}

#[derive(Deserialize)]
struct Core {
    user_results: Option<AuthorResults>,
}

#[derive(Deserialize)]
struct AuthorResults {
    result: Option<AuthorNode>,
}

#[derive(Deserialize)]
struct AuthorNode {
    rest_id: Option<String>,
    core: Option<AuthorCore>,
}

#[derive(Deserialize)]
struct AuthorCore {
    name: Option<String>,
}

#[derive(Deserialize)]
struct Legacy {
    user_id_str: Option<String>,
    created_at: Option<String>,
    full_text: Option<String>,
    entities: Option<Entities>,
    extended_entities: Option<ExtendedEntities>,
    in_reply_to_status_id_str: Option<String>,
    retweeted_status_results: Option<IgnoredAny>,
}

#[derive(Default, Deserialize)]
struct Entities {
    #[serde(default)]
    urls: Vec<Link>,
}

#[derive(Deserialize)]
struct Link {
    url: Option<String>,
    expanded_url: Option<String>,
}

#[derive(Deserialize)]
struct ExtendedEntities {
    #[serde(default)]
    media: Vec<Media>,
}

#[derive(Deserialize)]
struct Media {
    #[serde(rename = "type", default)]
    kind: String,
    media_url_https: Option<String>,
}

#[derive(Deserialize)]
struct NoteTweet {
    note_tweet_results: Option<NoteResults>,
}

#[derive(Deserialize)]
struct NoteResults {
    result: Option<Note>,
}

#[derive(Deserialize)]
struct Note {
    text: Option<String>,
    entity_set: Option<Entities>,
}

struct Seen {
    id: u64,
    at: Timestamp,
}

#[derive(Default)]
struct Read {
    tweets: bool,
    head: Option<Seen>,
}

pub(super) fn error_codes(body: &[u8]) -> Vec<i64> {
    serde_json::from_slice(body).map_or_default(|document: Document| document.codes())
}

pub(super) fn decode(body: &[u8], user_id: &str) -> Result<Page, DecodeError> {
    let mut document: Document = serde_json::from_slice(body).map_err(DecodeError::Json)?;
    let timeline = document
        .data
        .take()
        .and_then(|data| data.user_result_by_rest_id)
        .and_then(|user| user.result)
        .and_then(|user| user.profile_timeline_v2)
        .and_then(|holder| holder.timeline);
    let Some(timeline) = timeline else {
        return Err(DecodeError::Missing(document.codes()));
    };
    let mut page = Page::default();
    for instruction in timeline.instructions {
        match instruction.kind.as_str() {
            "TimelinePinEntry" => {
                let pinned = instruction.entry.and_then(|entry| entry.content);
                page.read(pinned, user_id)?;
            }
            "TimelineAddEntries" => {
                for entry in instruction.entries {
                    page.add(entry, user_id)?;
                }
            }
            _ => {}
        }
    }
    Ok(page)
}

impl Page {
    fn add(&mut self, entry: Entry, user_id: &str) -> Result<(), DecodeError> {
        let Some(mut content) = entry.content else {
            return Ok(());
        };
        if content.kind == "TimelineTimelineCursor" {
            if content.cursor_type.as_deref() == Some("Bottom") {
                self.bottom = content.value.take().filter(|value| !value.is_empty());
            }
            return Ok(());
        }
        let read = self.read(Some(content), user_id)?;
        self.entries += usize::from(read.tweets);
        let Some(head) = read.head else {
            return Ok(());
        };
        self.newest_entry = self.newest_entry.max(Some(head.id));
        self.oldest_entry = Some(self.oldest_entry.map_or(head.id, |id| id.min(head.id)));
        self.reach = Some(self.reach.map_or(head.at, |at| at.min(head.at)));
        Ok(())
    }

    fn read(&mut self, content: Option<Content>, user_id: &str) -> Result<Read, DecodeError> {
        let mut read = Read::default();
        let Some(content) = content else {
            return Ok(read);
        };
        let items = content
            .items
            .into_iter()
            .filter_map(|item| item.item.and_then(|entry| entry.content));
        for item in content.item.into_iter().chain(items) {
            let Some(tweet) = item
                .tweet_results
                .and_then(|results| results.result)
                .and_then(Tweet::resolve)
            else {
                continue;
            };
            read.tweets = true;
            if tweet.by_another(user_id) {
                continue;
            }
            let seen = tweet.seen()?;
            let author = tweet.author().ok_or(DecodeError::Post("author"))?;
            if author.id != user_id {
                continue;
            }
            if let Some(post) = tweet.original(&seen, author)? {
                self.posts.push(post);
            }
            if read.head.as_ref().is_none_or(|head| seen.id > head.id) {
                read.head = Some(seen);
            }
        }
        Ok(read)
    }
}

impl Tweet {
    fn resolve(self) -> Option<Self> {
        match self.kind.as_str() {
            "Tweet" => Some(self),
            "TweetWithVisibilityResults" => self.visible.map(|inner| *inner),
            _ => None,
        }
    }

    fn by_another(&self, user_id: &str) -> bool {
        self.legacy
            .as_ref()
            .and_then(|legacy| legacy.user_id_str.as_deref())
            .is_some_and(|id| id != user_id)
    }

    fn seen(&self) -> Result<Seen, DecodeError> {
        let id = self
            .rest_id
            .as_deref()
            .and_then(|id| id.parse().ok())
            .filter(|id| *id > 0)
            .ok_or(DecodeError::Post("identity"))?;
        let at = self
            .legacy
            .as_ref()
            .and_then(|legacy| legacy.created_at.as_deref())
            .and_then(posted_at)
            .ok_or(DecodeError::Post("creation time"))?;
        Ok(Seen { id, at })
    }

    fn author(&self) -> Option<Author> {
        let node = self.core.as_ref()?.user_results.as_ref()?.result.as_ref()?;
        let id = node.rest_id.as_deref().filter(|id| !id.is_empty())?;
        let name = node.core.as_ref()?.name.as_deref()?;
        Some(Author {
            id: storable(id),
            name: storable(name),
        })
    }

    fn text(&self) -> String {
        let note = self
            .note
            .as_ref()
            .and_then(|note| note.note_tweet_results.as_ref())
            .and_then(|results| results.result.as_ref())
            .and_then(|note| Some((note.text.as_deref()?, note.entity_set.as_ref())))
            .filter(|(text, _)| !text.is_empty());
        let legacy = self.legacy.as_ref();
        let (text, entities) = note.unwrap_or_else(|| {
            (
                legacy
                    .and_then(|legacy| legacy.full_text.as_deref())
                    .unwrap_or_default(),
                legacy.and_then(|legacy| legacy.entities.as_ref()),
            )
        });
        storable(&display_text(
            text,
            entities.map_or(&[], |entities| &entities.urls),
        ))
    }

    fn photos(&self) -> Vec<String> {
        let media = self
            .legacy
            .as_ref()
            .and_then(|legacy| legacy.extended_entities.as_ref())
            .map_or(&[][..], |entities| &entities.media);
        media
            .iter()
            .filter(|media| media.kind == "photo")
            .filter_map(|media| media.media_url_https.as_deref())
            .map(|url| {
                let base = url.split_once('?').map_or(url, |(base, _)| base);
                storable(&format!("{base}?name=orig"))
            })
            .collect()
    }

    fn original(mut self, seen: &Seen, author: Author) -> Result<Option<Post>, DecodeError> {
        let legacy = self.legacy.as_ref().ok_or(DecodeError::Post("body"))?;
        if legacy.retweeted_status_results.is_some() {
            return Ok(None);
        }
        let reply = legacy
            .in_reply_to_status_id_str
            .as_deref()
            .is_some_and(|id| !id.is_empty());
        let quote = self
            .quoted_tweet_results
            .take()
            .and_then(|results| results.result)
            .and_then(Self::resolve)
            .and_then(|quoted| {
                Some(Quote {
                    author: quoted.author()?,
                    posted_at: quoted.seen().ok()?.at,
                    text: quoted.text(),
                })
            });
        Ok(Some(Post {
            id: seen.id.to_string(),
            author,
            posted_at: seen.at,
            text: self.text(),
            reply,
            photos: self.photos(),
            quote,
        }))
    }
}

fn storable(text: &str) -> String {
    text.replace('\0', " ")
}

fn posted_at(raw: &str) -> Option<Timestamp> {
    let format = format_description!(
        "[weekday repr:short] [month repr:short] [day] [hour]:[minute]:[second] [offset_hour sign:mandatory][offset_minute] [year]"
    );
    let at = OffsetDateTime::parse(raw, format).ok()?;
    Timestamp::new(at.to_offset(UtcOffset::UTC))
}

fn display_text(raw: &str, links: &[Link]) -> String {
    let mut text = raw.to_owned();
    for link in links {
        let Some(short) = link.url.as_deref().filter(|url| !url.is_empty()) else {
            continue;
        };
        let expanded = link.expanded_url.as_deref().unwrap_or(short);
        let shown = if permalink(expanded) { "" } else { expanded };
        text = text.replacen(short, shown, 1);
    }
    unescape(&without_short_links(&text))
}

fn permalink(url: &str) -> bool {
    PERMALINKS.iter().any(|prefix| {
        url.strip_prefix(prefix)
            .and_then(|rest| rest.bytes().next())
            .is_some_and(word)
    })
}

const fn word(byte: u8) -> bool {
    byte.is_ascii_alphanumeric() || byte == b'_'
}

fn short_link(text: &str) -> Option<(usize, usize)> {
    let mut from = 0;
    while let Some(found) = text[from..].find("http") {
        let start = from + found;
        let rest = &text[start..];
        if let Some(prefix) = SHORT_LINKS.iter().find(|prefix| rest.starts_with(**prefix)) {
            let code = &rest.as_bytes()[prefix.len()..];
            if code.len() >= SHORT_LINK_CHARS && code[..SHORT_LINK_CHARS].iter().copied().all(word)
            {
                return Some((start, start + prefix.len() + SHORT_LINK_CHARS));
            }
        }
        from = start + "http".len();
    }
    None
}

fn without_short_links(text: &str) -> String {
    let mut out = String::with_capacity(text.len());
    let mut rest = text;
    while let Some((start, end)) = short_link(rest) {
        let kept = &rest[..start];
        out.push_str(kept.strip_suffix(' ').unwrap_or(kept));
        rest = &rest[end..];
    }
    out.push_str(rest);
    out
}

fn unescape(text: &str) -> String {
    ENTITIES
        .iter()
        .fold(text.to_owned(), |text, (entity, plain)| {
            text.replace(entity, plain)
        })
}
