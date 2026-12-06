use time::{Date, Month, PrimitiveDateTime, Time};

use crate::Photo;
use crate::schedulecard::{Card, Format, Item, Status};

pub fn date(d: u8) -> Date {
    Date::from_calendar_date(2026, Month::January, d).expect("valid test date")
}

pub fn photo() -> Photo {
    let mut px = Vec::with_capacity(240 * 320 * 4);
    for y in 0..320u32 {
        for x in 0..240u32 {
            let (dx, dy) = (i64::from(x) - 120, i64::from(y) - 130);
            let rgb = if dx * dx + dy * dy < 60 * 60 {
                [230, 90, 140]
            } else {
                [x * 255 / 239, y * 255 / 319, 128 + (x + y) % 64]
                    .map(|v| u8::try_from(v).expect("byte"))
            };
            px.extend_from_slice(&rgb);
            px.push(255);
        }
    }
    Photo::from_rgba8(240, 320, &px).expect("photo size")
}

fn item(day: u8, start: &str, status: Status, title: &str) -> Item {
    Item {
        start: start.to_owned(),
        title: title.to_owned(),
        ..Item::new(date(day), status)
    }
}

fn strings(v: &[&str]) -> Vec<String> {
    v.iter().map(|s| (*s).to_owned()).collect()
}

pub fn busy() -> Vec<Item> {
    let mut items = vec![
        Item {
            tags: strings(&["EN", "게임"]),
            ..item(5, "20:00", Status::Planned, "Minecraft 건축 마무리")
        },
        Item {
            with: strings(&["Kanade Otonose", "Ao Hiodoshi"]),
            from_post: true,
            ..item(5, "23:30", Status::Planned, "잡담 雑談 ASMR")
        },
        Item {
            place: "홀로라이브 스튜디오".to_owned(),
            note: "게스트 다수".to_owned(),
            ..item(
                6,
                "21:00",
                Status::Tentative,
                "아주 긴 제목이 계속 이어지는 특별 기념 방송 — 3D 라이브와 신곡 발표 그리고 팬아트 리뷰까지 한 번에",
            )
        },
        Item {
            note: "컨디션 회복".to_owned(),
            ..item(7, "", Status::Off, "")
        },
        item(8, "19:00", Status::Cancelled, "노래방 歌枠"),
        Item {
            prev_start: "21:00".to_owned(),
            highlight: true,
            tags: strings(&["JP"]),
            ..item(8, "22:00", Status::Planned, "ホロライブ 歌枠リレー")
        },
        Item {
            moved_from: Some(date(9)),
            ..item(10, "", Status::Planned, "🎉 축하 방송 ✨ 𝄞")
        },
        Item {
            with: strings(&["페코라", "마린 (선장)", "그 외 참가자"]),
            ..item(10, "18:00", Status::Planned, "콜라보")
        },
        item(10, "25:30", Status::Tentative, "심야 게임"),
        Item {
            converted: true,
            ..item(12, "01:00", Status::Planned, "다음날 새벽 연장")
        },
    ];
    items.extend(sunday());
    items
}

fn sunday() -> impl Iterator<Item = Item> {
    (0..6u8).map(|i| {
        item(
            11,
            &format!("{:02}:00", 9 + i * 2),
            Status::Planned,
            &format!("일요일 방송 {}", i + 1),
        )
    })
}

pub fn overflow() -> Vec<Item> {
    let mut items = Vec::new();
    for d in 5..=11 {
        for i in 0..3u8 {
            items.push(Item {
                with: strings(&["Sora", "Roboco", "Miko"]),
                place: "아주 먼 곳의 방송 스튜디오".to_owned(),
                note: "자세한 내용은 공지 참고".to_owned(),
                tags: strings(&["콜라보", "3D", "기념"]),
                ..item(
                    d,
                    &format!("{:02}:{:02}", 12 + i * 3, 15 * i),
                    Status::Planned,
                    &format!(
                        "{}끝",
                        "엄청나게 길고 넘치는 방송 제목 ".repeat(2 + usize::from(i))
                    ),
                )
            });
        }
    }
    items
}

pub const FALLBACK: &str = "UCzzFallbackChannel00000";
pub const TSUZURI: &str = "UCy9mgxB8pn2C4aNK_MPthDQ";
pub const KYOKO: &str = "UCSjQDxud2HkAO2DVD3lwxmw";
pub const SOPIA: &str = "UCROQtXcp2loQEmvpe5rhJzQ";
pub const MELA: &str = "UC8eitCE9Z6EwUCs-VUi1blg";

#[derive(Clone, Copy)]
pub enum Items {
    Busy,
    Overflow,
    Empty,
}

pub struct Case {
    pub name: String,
    pub channel: &'static str,
    pub variant: Option<&'static str>,
    pub format: Format,
    pub items: Items,
    pub photo: bool,
}

pub fn card(c: &Case) -> Card {
    let at = PrimitiveDateTime::new(date(4), Time::from_hms(12, 34, 0).expect("valid time"));
    Card {
        channel_id: c.channel.to_owned(),
        member_name: "테스트 멤버 Test".to_owned(),
        week_start: date(5),
        week_end: date(11),
        extracted_at: at.assume_utc(),
        items: match c.items {
            Items::Busy => busy(),
            Items::Overflow => overflow(),
            Items::Empty => Vec::new(),
        },
        photo: c.photo.then(photo),
        variant: c.variant.map(str::to_owned),
    }
}

const CHANNELS: [(&str, &str); 5] = [
    ("fallback", FALLBACK),
    ("tsuzuri", TSUZURI),
    ("kyoko", KYOKO),
    ("sopia", SOPIA),
    ("mela", MELA),
];

const VARIANTS: [[&str; 3]; 11] = [
    ["tsuzuri", TSUZURI, "postage-diary"],
    ["tsuzuri", TSUZURI, "airmail-envelope"],
    ["tsuzuri", TSUZURI, "royal-post-uniform"],
    ["kyoko", KYOKO, "polished-light"],
    ["kyoko", KYOKO, "polished-dark"],
    ["sopia", SOPIA, "pastel-orbit"],
    ["sopia", SOPIA, "deep-space-hud"],
    ["sopia", SOPIA, "cyber-science-pop"],
    ["mela", MELA, "aqua-matsuri"],
    ["mela", MELA, "hikeshi-night"],
    ["mela", MELA, "dual-tone-shrine"],
];

fn case(name: &str, channel: &'static str, format: Format, items: Items) -> Case {
    Case {
        name: name.to_owned(),
        channel,
        variant: None,
        format,
        items,
        photo: false,
    }
}

pub fn all() -> Vec<Case> {
    let mut out = themed();
    out.extend(edge_cases());
    out
}

pub fn find(name: &str) -> Case {
    all()
        .into_iter()
        .find(|c| c.name == name)
        .expect("known test case")
}

fn themed() -> Vec<Case> {
    let mut out = Vec::new();
    let formats = [
        Format::Landscape16x9,
        Format::Landscape4x3,
        Format::Portrait3x4,
    ];
    for (i, (name, id)) in CHANNELS.iter().enumerate() {
        for (j, f) in formats.iter().enumerate() {
            out.push(Case {
                photo: (i + j) % 2 == 0,
                ..case(&format!("{name}-{}", f.as_str()), id, *f, Items::Busy)
            });
        }
    }
    for [name, id, v] in VARIANTS {
        out.push(Case {
            variant: Some(v),
            photo: true,
            ..case(&format!("{name}-{v}"), id, Format::Portrait3x4, Items::Busy)
        });
    }
    out
}

impl Case {
    fn variant(self, v: &'static str) -> Self {
        Self {
            variant: Some(v),
            ..self
        }
    }

    fn photo(self) -> Self {
        Self {
            photo: true,
            ..self
        }
    }
}

fn edge_cases() -> [Case; 8] {
    use Format::{Landscape4x3, Landscape16x9, Portrait3x4};
    use Items::{Busy, Empty, Overflow};
    [
        case("empty-fallback-16x9", FALLBACK, Landscape16x9, Empty),
        case("empty-mela-hikeshi", MELA, Portrait3x4, Empty).variant("hikeshi-night"),
        case("overflow-kyoko-4x3", KYOKO, Landscape4x3, Overflow),
        case("overflow-tsuzuri-airmail", TSUZURI, Portrait3x4, Overflow)
            .variant("airmail-envelope"),
        case("overflow-sopia-16x9", SOPIA, Landscape16x9, Overflow).photo(),
        case("overflow-mela-3x4", MELA, Portrait3x4, Overflow),
        case("orbit-busy", SOPIA, Portrait3x4, Busy).photo(),
        case("orbit-overflow", KYOKO, Portrait3x4, Overflow),
    ]
}
