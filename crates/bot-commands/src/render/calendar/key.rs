use hololive_render_calendar::{PageKind, Theme};
use hololive_shared::hex::hex;
use hololive_shared::sha256::sha256;
use hololive_store::member::{CalendarEntry, Member};

use crate::render::record;

pub(in crate::render) const RENDER_REVISION: u32 = 12;
const SHARED_KEY_PREFIX: &str = "bot:calendar:album:v12";

#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, PartialOrd, Ord)]
pub struct CalendarMonth {
    pub year: i32,
    pub month: u8,
}

#[derive(Clone, Debug, PartialEq, Eq, Hash)]
pub(in crate::render) struct CalendarKey {
    pub(in crate::render) scope: CalendarMonth,
    pub(in crate::render) kind: PageKind,
    pub(in crate::render) theme: Theme,
    pub(in crate::render) entries_hash: String,
}

impl CalendarKey {
    pub(in crate::render) fn new(
        scope: CalendarMonth,
        kind: PageKind,
        theme: Theme,
        entries: &[CalendarEntry],
    ) -> Self {
        Self {
            scope,
            kind,
            theme,
            entries_hash: hash_entries(scope, kind, entries),
        }
    }

    pub(in crate::render) fn album_key(&self) -> String {
        format!(
            "{SHARED_KEY_PREFIX}:{:04}-{:02}:{}:{}",
            self.scope.year,
            self.scope.month,
            self.kind.as_str(),
            self.theme.as_str()
        )
    }

    pub(in crate::render) fn record_hash(&self) -> [u8; 32] {
        record::content_hash(RENDER_REVISION, &self.entries_hash)
    }
}

struct Hasher(Vec<u8>);

impl Hasher {
    fn int(&mut self, value: i64) {
        self.0
            .extend_from_slice(&u64::try_from(value).unwrap_or(0).to_be_bytes());
    }

    fn len(&mut self, value: usize) {
        self.0.extend_from_slice(&(value as u64).to_be_bytes());
    }

    fn text(&mut self, value: &str) {
        self.len(value.len());
        self.0.extend_from_slice(value.as_bytes());
    }

    fn member(&mut self, member: &Member) {
        self.int(i64::from(member.id));
        self.text(&member.channel_id);
        self.text(&member.name);
        self.text(&member.name_ko);
        self.text(&member.short_korean_name);
        self.text(&member.photo);
        self.len(member.units.len());
        for unit in &member.units {
            self.text(unit);
        }
    }
}

pub(in crate::render) fn hash_entries(
    scope: CalendarMonth,
    kind: PageKind,
    entries: &[CalendarEntry],
) -> String {
    let mut h = Hasher(Vec::new());
    h.int(i64::from(scope.year));
    h.int(i64::from(scope.month));
    h.text(kind.as_str());
    h.len(entries.len());
    for entry in entries {
        h.int(i64::from(entry.day));
        h.text(entry.kind.label());
        h.int(i64::from(entry.ordinal));
        h.member(&entry.member);
    }
    hex(&sha256(&h.0))
}

pub(in crate::render) fn unique_photo_urls(
    entries: &[CalendarEntry],
    limit: usize,
) -> (Vec<String>, bool) {
    let mut urls: Vec<String> = Vec::new();
    for entry in entries {
        let photo = &entry.member.photo;
        if photo.is_empty() || urls.contains(photo) {
            continue;
        }
        if urls.len() >= limit {
            return (urls, true);
        }
        urls.push(photo.clone());
    }
    (urls, false)
}
