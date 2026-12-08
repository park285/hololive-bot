use std::fmt;

use hololive_shared::sha256::sha256;
use time::OffsetDateTime;

#[cfg(test)]
mod tests;

const NOTIFIED: &str = "notified:";
pub(crate) const CLAIM: &str = "notified:claim:";
const LOGICAL_CLAIM: &str = "notified:claim:event:";
const UPCOMING: &str = "notified:upcoming:event:";
pub(crate) const ROOM_TRANSITION: &str = "notified:schedule:transition:room:";
const SCHEDULE_INDEX: &str = "notified:schedule:index:";
pub(crate) const SCHEDULE_TRANSITION: &str = "notified:schedule:transition:event:";
const UNTITLED: &str = "untitled";

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Category {
    Live,
    Target,
    Minutes(i64),
    LiveCatchup,
}

impl Category {
    pub fn before_start(targets: &[u16], minutes_until: i64) -> Self {
        if minutes_until == 0 {
            Self::Live
        } else if targets
            .iter()
            .any(|&target| i64::from(target) == minutes_until)
        {
            Self::Target
        } else {
            Self::Minutes(minutes_until)
        }
    }
}

impl fmt::Display for Category {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Live => f.write_str("live"),
            Self::Target => f.write_str("target"),
            Self::Minutes(minutes) => write!(f, "{minutes}"),
            Self::LiveCatchup => f.write_str("live_catchup"),
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct TitleFingerprint([u8; 8]);

impl TitleFingerprint {
    pub fn new(title: &str, stream_id: &str) -> Self {
        let key = [title, stream_id]
            .into_iter()
            .map(fingerprint_key)
            .find(|key| !key.is_empty());
        let digest = sha256(key.as_deref().unwrap_or(UNTITLED).as_bytes());
        let mut prefix = [0; 8];
        prefix.copy_from_slice(&digest[..8]);
        Self(prefix)
    }
}

impl fmt::Display for TitleFingerprint {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        self.0.iter().try_for_each(|byte| write!(f, "{byte:02x}"))
    }
}

const fn ignored(c: char) -> bool {
    matches!(
        c,
        ' ' | '-'
            | '_'
            | '.'
            | '!'
            | '\''
            | '?'
            | '('
            | ')'
            | '&'
            | ','
            | ':'
            | ';'
            | '☆'
            | '・'
            | 'ー'
            | '—'
            | '\u{2018}'
            | '\u{2019}'
            | '\u{3001}'
            | '\u{3002}'
            | '\u{300C}'
            | '\u{300D}'
            | '\u{3010}'
            | '\u{3011}'
            | '\u{FF01}'
            | '\u{FF06}'
            | '\u{FF08}'
            | '\u{FF09}'
            | '\u{FF0C}'
            | '\u{FF1A}'
            | '\u{FF1B}'
            | '\u{FF1F}'
    )
}

fn simple_lowercase(c: char) -> char {
    if c == '\u{130}' {
        return 'i';
    }
    c.to_lowercase().next().unwrap_or(c)
}

fn fingerprint_key(text: &str) -> String {
    text.trim()
        .chars()
        .map(simple_lowercase)
        .filter(|&c| !ignored(c))
        .collect()
}

const fn minute(at: OffsetDateTime) -> i64 {
    at.unix_timestamp().div_euclid(60) * 60
}

fn claimed_minute(at: Option<OffsetDateTime>) -> i64 {
    at.map_or(0, minute)
}

pub fn notified(stream_id: &str) -> String {
    format!("{NOTIFIED}{stream_id}")
}

pub fn claim(
    room_id: &str,
    stream_id: &str,
    scheduled: Option<OffsetDateTime>,
    category: Category,
) -> String {
    let at = claimed_minute(scheduled);
    format!("{CLAIM}{room_id}:{stream_id}:{at}:{category}")
}

#[derive(Clone, Copy, Debug)]
pub struct Event<'a> {
    pub room_id: &'a str,
    pub channel_id: &'a str,
    pub stream_id: &'a str,
    pub title: &'a str,
}

impl Event<'_> {
    fn fingerprint(&self) -> TitleFingerprint {
        TitleFingerprint::new(self.title, self.stream_id)
    }

    pub fn claim(&self, scheduled: Option<OffsetDateTime>, category: Category) -> String {
        let Self {
            room_id,
            channel_id,
            ..
        } = self;
        let at = claimed_minute(scheduled);
        let fingerprint = self.fingerprint();
        format!("{LOGICAL_CLAIM}{room_id}:{channel_id}:{at}:{fingerprint}:{category}")
    }

    pub fn upcoming(&self, scheduled: OffsetDateTime) -> String {
        let Self {
            room_id,
            channel_id,
            ..
        } = self;
        let at = minute(scheduled);
        let fingerprint = self.fingerprint();
        format!("{UPCOMING}{room_id}:{channel_id}:{at}:{fingerprint}")
    }

    pub fn room_transition(&self, from: OffsetDateTime, to: OffsetDateTime) -> String {
        let Self {
            room_id, stream_id, ..
        } = self;
        let (from, to) = (minute(from), minute(to));
        format!("{ROOM_TRANSITION}{room_id}:{stream_id}:{from}:{to}")
    }

    pub fn schedule_index(&self) -> String {
        let Self {
            room_id,
            channel_id,
            ..
        } = self;
        let fingerprint = self.fingerprint();
        format!("{SCHEDULE_INDEX}{room_id}:{channel_id}:{fingerprint}")
    }

    pub fn schedule_transition(&self, from: OffsetDateTime, to: OffsetDateTime) -> String {
        let Self {
            room_id,
            channel_id,
            ..
        } = self;
        let (from, to) = (minute(from), minute(to));
        let fingerprint = self.fingerprint();
        format!("{SCHEDULE_TRANSITION}{room_id}:{channel_id}:{fingerprint}:{from}:{to}")
    }
}
