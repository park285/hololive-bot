use icu_normalizer::ComposingNormalizerBorrowed;

mod classify;
mod review;
mod rules;
#[cfg(test)]
mod tests;

pub use classify::{
    Classification, ClassificationSource, Decision, MIN_DECISION_CONFIDENCE, Signals, VideoInput,
    classify, classify_video, classify_with_source, normalize_topic_id, topic_matches,
};
pub use review::{ReviewError, VideoReview, validate_video_reviews};
pub use rules::{Rules, RulesError};

#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum Type {
    Game,
    Talk,
    Singing,
    Asmr,
    Membership,
    Event,
    HorseRacing,
    Watchalong,
    News,
    Other,
    Unknown,
}

const ALIASES: [(&str, Type); 64] = [
    ("game", Type::Game),
    ("games", Type::Game),
    ("gaming", Type::Game),
    ("게임", Type::Game),
    ("겜", Type::Game),
    ("게임방송", Type::Game),
    ("talk", Type::Talk),
    ("zatsudan", Type::Talk),
    ("free_talk", Type::Talk),
    ("free-talk", Type::Talk),
    ("잡담", Type::Talk),
    ("토크", Type::Talk),
    ("수다", Type::Talk),
    ("singing", Type::Singing),
    ("song", Type::Singing),
    ("karaoke", Type::Singing),
    ("music", Type::Singing),
    ("노래", Type::Singing),
    ("노래방", Type::Singing),
    ("歌枠", Type::Singing),
    ("우타와꾸", Type::Singing),
    ("asmr", Type::Asmr),
    ("membership", Type::Membership),
    ("member", Type::Membership),
    ("members", Type::Membership),
    ("membersonly", Type::Membership),
    ("memberonly", Type::Membership),
    ("멤버십", Type::Membership),
    ("멤버한정", Type::Membership),
    ("멤버전용", Type::Membership),
    ("event", Type::Event),
    ("events", Type::Event),
    ("birthday", Type::Event),
    ("3d", Type::Event),
    ("outfit", Type::Event),
    ("이벤트", Type::Event),
    ("기념", Type::Event),
    ("생일", Type::Event),
    ("신의상", Type::Event),
    ("3d방송", Type::Event),
    ("horse_racing", Type::HorseRacing),
    ("horse-racing", Type::HorseRacing),
    ("horseracing", Type::HorseRacing),
    ("keiba", Type::HorseRacing),
    ("경마", Type::HorseRacing),
    ("競馬", Type::HorseRacing),
    ("watchalong", Type::Watchalong),
    ("watch-along", Type::Watchalong),
    ("watch-party", Type::Watchalong),
    ("watch_party", Type::Watchalong),
    ("watchparty", Type::Watchalong),
    ("동시시청", Type::Watchalong),
    ("같이보기", Type::Watchalong),
    ("news", Type::News),
    ("notice", Type::News),
    ("announcement", Type::News),
    ("뉴스", Type::News),
    ("공지", Type::News),
    ("other", Type::Other),
    ("variety", Type::Other),
    ("etc", Type::Other),
    ("기타", Type::Other),
    ("unknown", Type::Unknown),
    ("미분류", Type::Unknown),
];

#[derive(Clone, Copy, Debug, PartialEq, Eq, thiserror::Error)]
#[error("unknown broadcast type")]
pub struct ParseTypeError;

impl Type {
    pub const ALL: [Self; 11] = [
        Self::Game,
        Self::Talk,
        Self::Singing,
        Self::Asmr,
        Self::Membership,
        Self::Event,
        Self::HorseRacing,
        Self::Watchalong,
        Self::News,
        Self::Other,
        Self::Unknown,
    ];

    pub const fn code(self) -> &'static str {
        match self {
            Self::Game => "game",
            Self::Talk => "talk",
            Self::Singing => "singing",
            Self::Asmr => "asmr",
            Self::Membership => "membership",
            Self::Event => "event",
            Self::HorseRacing => "horse_racing",
            Self::Watchalong => "watchalong",
            Self::News => "news",
            Self::Other => "other",
            Self::Unknown => "unknown",
        }
    }

    pub fn from_code(code: &str) -> Option<Self> {
        Self::ALL.into_iter().find(|kind| kind.code() == code)
    }

    pub const fn label(self) -> &'static str {
        match self {
            Self::Game => "게임",
            Self::Talk => "잡담",
            Self::Singing => "노래",
            Self::Asmr => "ASMR",
            Self::Membership => "멤버십",
            Self::Event => "이벤트",
            Self::HorseRacing => "경마",
            Self::Watchalong => "동시시청",
            Self::News => "뉴스/공지",
            Self::Other => "기타",
            Self::Unknown => "미분류",
        }
    }

    pub fn is_alias(raw: &str) -> bool {
        raw.parse::<Self>().is_ok()
    }
}

impl std::str::FromStr for Type {
    type Err = ParseTypeError;

    fn from_str(raw: &str) -> Result<Self, Self::Err> {
        let token = normalize_token(raw);
        ALIASES
            .iter()
            .find(|(alias, _)| *alias == token)
            .map(|&(_, kind)| kind)
            .ok_or(ParseTypeError)
    }
}

pub fn normalize_token(value: &str) -> String {
    let normalized = ComposingNormalizerBorrowed::new_nfkc().normalize(value);
    let lowered = normalized.trim().to_lowercase();
    lowered
        .strip_prefix('#')
        .unwrap_or(&lowered)
        .replace(' ', "_")
}
