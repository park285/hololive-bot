use std::sync::Arc;

use time::Month;

use crate::Photo;
use crate::calendar::{Entry, Kind, Member, Page, PageKind, Theme};

#[derive(Clone, Copy)]
pub enum Look {
    Grad,
    Matte,
    Gray,
}

type Row = (i32, Option<&'static str>, i32);

struct Who {
    key: &'static str,
    short: &'static str,
    name_ko: &'static str,
    name: &'static str,
    unit: &'static str,
    photo: Option<(Look, u32)>,
}

const ROSTER: [Who; 20] = [
    Who {
        key: "pekora",
        short: "페코라",
        name_ko: "우사다 페코라",
        name: "Usada Pekora",
        unit: "3기생",
        photo: Some((Look::Grad, 1)),
    },
    Who {
        key: "marine",
        short: "마린",
        name_ko: "호쇼 마린",
        name: "Houshou Marine",
        unit: "3기생",
        photo: Some((Look::Matte, 2)),
    },
    Who {
        key: "noel",
        short: "노엘",
        name_ko: "시로가네 노엘",
        name: "Shirogane Noel",
        unit: "3기생",
        photo: Some((Look::Grad, 3)),
    },
    Who {
        key: "flare",
        short: "후레아",
        name_ko: "시라누이 후레아",
        name: "Shiranui Flare",
        unit: "3기생",
        photo: None,
    },
    Who {
        key: "rushia",
        short: "",
        name_ko: "",
        name: "兎田ぺこら",
        unit: "",
        photo: Some((Look::Gray, 4)),
    },
    Who {
        key: "calli",
        short: "",
        name_ko: "Mori Calliope (모리 칼리오페)",
        name: "Mori Calliope",
        unit: "holoMyth English Generation 1",
        photo: Some((Look::Grad, 5)),
    },
    Who {
        key: "kiara",
        short: "키아라",
        name_ko: "타카나시 키아라",
        name: "Takanashi Kiara",
        unit: "holoMyth",
        photo: Some((Look::Matte, 6)),
    },
    Who {
        key: "ina",
        short: "이나",
        name_ko: "니노마에 이나니스",
        name: "Ninomae Ina'nis",
        unit: "holoMyth",
        photo: None,
    },
    Who {
        key: "gura",
        short: "구라",
        name_ko: "가우르 구라",
        name: "Gawr Gura",
        unit: "holoMyth",
        photo: Some((Look::Grad, 7)),
    },
    Who {
        key: "amelia",
        short: "아멜리아",
        name_ko: "왓슨 아멜리아",
        name: "Watson Amelia",
        unit: "holoMyth",
        photo: Some((Look::Matte, 8)),
    },
    Who {
        key: "suisei",
        short: "스이세이",
        name_ko: "호시마치 스이세이",
        name: "Hoshimachi Suisei",
        unit: "",
        photo: Some((Look::Grad, 9)),
    },
    Who {
        key: "sora",
        short: "소라",
        name_ko: "토키노 소라",
        name: "Tokino Sora",
        unit: "0기생",
        photo: Some((Look::Grad, 10)),
    },
    Who {
        key: "roboco",
        short: "로보코",
        name_ko: "로보코",
        name: "Roboco",
        unit: "0기생",
        photo: None,
    },
    Who {
        key: "miko",
        short: "미코",
        name_ko: "사쿠라 미코",
        name: "Sakura Miko",
        unit: "0기생",
        photo: Some((Look::Matte, 11)),
    },
    Who {
        key: "azki",
        short: "AZKi",
        name_ko: "AZKi",
        name: "AZKi",
        unit: "0기생",
        photo: Some((Look::Grad, 12)),
    },
    Who {
        key: "longname",
        short: "아주아주아주긴이름의멤버입니다",
        name_ko: "아주아주아주긴이름의멤버입니다 풀네임도 깁니다",
        name: "Very Long Member Name",
        unit: "아주 긴 유닛 이름 테스트 그룹 이름",
        photo: Some((Look::Grad, 13)),
    },
    Who {
        key: "fubuki",
        short: "후부키",
        name_ko: "시라카미 후부키",
        name: "Shirakami Fubuki",
        unit: "1기생 · 게이머즈",
        photo: Some((Look::Matte, 14)),
    },
    Who {
        key: "mio",
        short: "미오",
        name_ko: "오오카미 미오",
        name: "Ookami Mio",
        unit: "게이머즈",
        photo: Some((Look::Grad, 15)),
    },
    Who {
        key: "korone",
        short: "코로네",
        name_ko: "이누가미 코로네",
        name: "Inugami Korone",
        unit: "게이머즈",
        photo: None,
    },
    Who {
        key: "okayu",
        short: "오카유",
        name_ko: "네코마타 오카유",
        name: "Nekomata Okayu",
        unit: "게이머즈",
        photo: Some((Look::Gray, 16)),
    },
];

const BDAY_JUNE: &[Row] = &[
    (3, Some("pekora"), 0),
    (3, Some("marine"), 0),
    (7, Some("noel"), 0),
    (12, Some("flare"), 0),
    (12, Some("rushia"), 0),
    (12, Some("calli"), 0),
    (15, Some("kiara"), 0),
    (18, Some("longname"), 0),
    (21, Some("gura"), 0),
    (24, Some("suisei"), 0),
    (27, Some("amelia"), 0),
    (30, None, 0),
    (31, Some("ina"), 0),
];

const ANNIV_OCT: &[Row] = &[
    (2, Some("fubuki"), 8),
    (2, Some("mio"), 8),
    (2, Some("korone"), 8),
    (2, Some("okayu"), 8),
    (2, Some("sora"), 8),
    (2, Some("roboco"), 8),
    (2, Some("miko"), 8),
    (9, Some("calli"), 5),
    (9, Some("kiara"), 5),
    (9, Some("ina"), 5),
    (9, Some("gura"), 5),
    (9, Some("amelia"), 5),
    (14, Some("suisei"), 7),
    (19, Some("longname"), 1),
    (25, Some("azki"), 7),
    (25, Some("sora"), 9),
    (28, Some("pekora"), 6),
];

const BDAY_MARCH: &[Row] = &[
    (1, Some("fubuki"), 0),
    (5, Some("sora"), 0),
    (5, Some("roboco"), 0),
    (9, Some("longname"), 0),
    (14, Some("calli"), 0),
    (14, Some("kiara"), 0),
    (14, Some("ina"), 0),
    (20, Some("miko"), 0),
    (22, None, 0),
    (31, Some("okayu"), 0),
];

const ANNIV_AUG: &[Row] = &[
    (1, Some("pekora"), 6),
    (8, Some("marine"), 6),
    (8, Some("noel"), 6),
    (15, Some("azki"), 7),
    (29, Some("suisei"), 8),
    (30, Some("mio"), 7),
    (31, Some("fubuki"), 8),
];

#[derive(Clone, Copy)]
pub enum List {
    Empty,
    Fixed(&'static [Row]),
    Crowded,
}

#[derive(Clone, Copy)]
pub struct Case {
    pub name: &'static str,
    pub theme: Theme,
    pub year: i32,
    pub month: Month,
    pub bday: bool,
    pub list: List,
}

pub const CASES: [Case; 17] = [
    Case {
        name: "prism-bday",
        theme: Theme::PrismDaylight,
        year: 2026,
        month: Month::June,
        bday: true,
        list: List::Fixed(BDAY_JUNE),
    },
    Case {
        name: "prism-anniv",
        theme: Theme::PrismDaylight,
        year: 2026,
        month: Month::October,
        bday: false,
        list: List::Fixed(ANNIV_OCT),
    },
    Case {
        name: "prism-empty",
        theme: Theme::PrismDaylight,
        year: 2026,
        month: Month::February,
        bday: true,
        list: List::Empty,
    },
    Case {
        name: "prism-crowded",
        theme: Theme::PrismDaylight,
        year: 2026,
        month: Month::August,
        bday: true,
        list: List::Crowded,
    },
    Case {
        name: "shirokami-bday",
        theme: Theme::ShirokamiRisograph,
        year: 2026,
        month: Month::June,
        bday: true,
        list: List::Fixed(BDAY_JUNE),
    },
    Case {
        name: "shirokami-anniv",
        theme: Theme::ShirokamiRisograph,
        year: 2026,
        month: Month::October,
        bday: false,
        list: List::Fixed(ANNIV_OCT),
    },
    Case {
        name: "sakura-bday",
        theme: Theme::SakuraSoraPress,
        year: 2026,
        month: Month::March,
        bday: true,
        list: List::Fixed(BDAY_MARCH),
    },
    Case {
        name: "sakura-anniv",
        theme: Theme::SakuraSoraPress,
        year: 2026,
        month: Month::August,
        bday: false,
        list: List::Fixed(ANNIV_AUG),
    },
    Case {
        name: "museum-bday",
        theme: Theme::MuseumArchive,
        year: 2026,
        month: Month::August,
        bday: true,
        list: List::Crowded,
    },
    Case {
        name: "museum-anniv",
        theme: Theme::MuseumArchive,
        year: 2026,
        month: Month::October,
        bday: false,
        list: List::Fixed(ANNIV_OCT),
    },
    Case {
        name: "cream-bday",
        theme: Theme::CreamBromide,
        year: 2026,
        month: Month::June,
        bday: true,
        list: List::Fixed(BDAY_JUNE),
    },
    Case {
        name: "cream-anniv",
        theme: Theme::CreamBromide,
        year: 2026,
        month: Month::August,
        bday: false,
        list: List::Fixed(ANNIV_AUG),
    },
    Case {
        name: "kurokami-bday",
        theme: Theme::KurokamiRisograph,
        year: 2026,
        month: Month::March,
        bday: true,
        list: List::Fixed(BDAY_MARCH),
    },
    Case {
        name: "kurokami-anniv",
        theme: Theme::KurokamiRisograph,
        year: 2026,
        month: Month::October,
        bday: false,
        list: List::Fixed(ANNIV_OCT),
    },
    Case {
        name: "holo-bday",
        theme: Theme::HoloStage,
        year: 2026,
        month: Month::June,
        bday: true,
        list: List::Fixed(BDAY_JUNE),
    },
    Case {
        name: "holo-anniv",
        theme: Theme::HoloStage,
        year: 2026,
        month: Month::August,
        bday: false,
        list: List::Fixed(ANNIV_AUG),
    },
    Case {
        name: "poster-empty",
        theme: Theme::KurokamiRisograph,
        year: 2015,
        month: Month::February,
        bday: false,
        list: List::Empty,
    },
];

pub fn find(name: &str) -> Case {
    *CASES.iter().find(|c| c.name == name).expect("golden case")
}

const fn grad(seed: u32, x: u32, y: u32) -> [u32; 3] {
    [
        40 + seed * 61 % 160 + x * 50 / 127,
        30 + seed * 97 % 150 + y * 60 / 127,
        60 + seed * 131 % 140 + (x + y) * 40 / 254,
    ]
}

const fn pixel(look: Look, seed: u32, x: u32, y: u32) -> [u32; 3] {
    match look {
        Look::Grad => grad(seed, x, y),
        Look::Matte => {
            let (dx, dy) = (x.abs_diff(64), y.abs_diff(64));
            if dx * dx + dy * dy <= 48 * 48 {
                grad(seed, x, y)
            } else {
                [255; 3]
            }
        }
        Look::Gray => [80 + (x + y) * 100 / 254; 3],
    }
}

pub fn photo(look: Look, seed: u32) -> Arc<Photo> {
    let mut rgba = Vec::with_capacity(128 * 128 * 4);
    for y in 0..128 {
        for x in 0..128 {
            let [r, g, b] = pixel(look, seed, x, y);
            rgba.extend([r, g, b, 255].map(|v| u8::try_from(v).expect("channel")));
        }
    }
    Arc::new(Photo::from_rgba8(128, 128, &rgba).expect("photo"))
}

fn member(key: &str) -> Member {
    let w = ROSTER.iter().find(|w| w.key == key).expect("roster key");
    Member {
        short_korean_name: w.short.to_owned(),
        name_ko: w.name_ko.to_owned(),
        name: w.name.to_owned(),
        unit: (!w.unit.is_empty()).then(|| w.unit.to_owned()),
        photo: w.photo.map(|(look, seed)| photo(look, seed)),
    }
}

fn rows(list: List) -> Vec<Row> {
    match list {
        List::Empty => Vec::new(),
        List::Fixed(rows) => rows.to_vec(),
        List::Crowded => (0..24)
            .map(|i: usize| {
                let day = i32::try_from(1 + (i * 5) % 28).expect("day");
                (day, Some(ROSTER[i % 20].key), 0)
            })
            .collect(),
    }
}

pub fn page(case: &Case) -> Page {
    let kind = if case.bday {
        Kind::Birthday
    } else {
        Kind::Anniversary
    };
    Page {
        year: case.year,
        month: case.month,
        kind: if case.bday {
            PageKind::Birthday
        } else {
            PageKind::Anniversary
        },
        theme: case.theme,
        entries: rows(case.list)
            .into_iter()
            .map(|(day, key, ordinal)| Entry {
                day,
                kind,
                ordinal,
                member: key.map(member),
            })
            .collect(),
        empty_text: "등록된 기념일이 없습니다.".to_owned(),
        unknown_name: String::new(),
    }
}
