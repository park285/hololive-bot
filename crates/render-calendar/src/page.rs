use std::sync::Arc;

use hololive_render::Photo;
use time::Month;

pub const DEFAULT_EMPTY_TEXT: &str = "등록된 기념일이 없습니다.";

pub const DEFAULT_UNKNOWN_NAME: &str = "알 수 없음";

#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, strum::IntoStaticStr)]
#[strum(const_into_str, serialize_all = "snake_case")]
pub enum Theme {
    PrismDaylight,
    ShirokamiRisograph,
    SakuraSoraPress,
    MuseumArchive,
    CreamBromide,
    KurokamiRisograph,
    HoloStage,
}

impl Theme {
    pub const POOL: [Self; 7] = [
        Self::PrismDaylight,
        Self::ShirokamiRisograph,
        Self::SakuraSoraPress,
        Self::MuseumArchive,
        Self::CreamBromide,
        Self::KurokamiRisograph,
        Self::HoloStage,
    ];
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum Kind {
    Birthday,
    Anniversary,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, strum::IntoStaticStr)]
#[strum(const_into_str, serialize_all = "snake_case")]
pub enum PageKind {
    Empty,
    Birthday,
    Anniversary,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Member {
    pub short_korean_name: String,
    pub name_ko: String,
    pub name: String,
    pub unit: Option<String>,
    pub photo: Option<Arc<Photo>>,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Entry {
    pub day: i32,
    pub kind: Kind,
    pub ordinal: i32,
    pub member: Option<Member>,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Page {
    pub year: i32,
    pub month: Month,
    pub kind: PageKind,
    pub theme: Theme,
    pub entries: Vec<Entry>,
    pub empty_text: String,
    pub unknown_name: String,
}
