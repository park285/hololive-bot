use hololive_render::calendar::{PageKind, Theme};
use hololive_shared::member::{CalendarEntry, Member};
use hololive_shared::sha256::sha256;
use hololive_shared::youtube::hex;

pub(in crate::bot::render) const CACHE_VERSION: &str = "v11";

#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, PartialOrd, Ord)]
pub struct CalendarMonth {
    pub year: i32,
    pub month: u8,
}

#[derive(Clone, Debug, PartialEq, Eq, Hash)]
pub(in crate::bot::render) struct CalendarKey {
    pub(in crate::bot::render) scope: CalendarMonth,
    pub(in crate::bot::render) kind: PageKind,
    pub(in crate::bot::render) theme: Theme,
    pub(in crate::bot::render) entries_hash: String,
}

impl CalendarKey {
    pub(in crate::bot::render) fn new(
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

    pub(in crate::bot::render) fn album_key(&self) -> String {
        format!(
            "bot:calendar:album:{CACHE_VERSION}:{:04}-{:02}:{}:{}",
            self.scope.year,
            self.scope.month,
            self.kind.as_str(),
            self.theme.as_str()
        )
    }

    pub(in crate::bot::render) fn record_hash(&self) -> [u8; 32] {
        sha256(self.entries_hash.as_bytes())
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

pub(in crate::bot::render) fn hash_entries(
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

pub(in crate::bot::render) fn unique_photo_urls(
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
