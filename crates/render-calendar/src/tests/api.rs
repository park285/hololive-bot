use std::error::Error;
use time::Month;

use super::cases;
use super::renderer;
use crate::model::{Spec, group_by_day};
use crate::{
    DEFAULT_EMPTY_TEXT, DEFAULT_UNKNOWN_NAME, Entry, Kind, Member, Page, PageKind, RenderError,
    Theme, split_pages,
};
use std::sync::Arc;

use hololive_render::Photo;
use hololive_render::decode::{Format, decode};

#[test]
fn themes_keep_their_stored_names_and_pool_order() {
    let names: Vec<&str> = Theme::POOL.iter().map(|t| t.as_str()).collect();
    assert_eq!(
        names,
        [
            "prism_daylight",
            "shirokami_risograph",
            "sakura_sora_press",
            "museum_archive",
            "cream_bromide",
            "kurokami_risograph",
            "holo_stage",
        ]
    );
    for theme in Theme::POOL {
        assert_eq!(theme.as_str().parse::<Theme>(), Ok(theme));
        assert_eq!(Theme::normalize(theme.as_str()), theme);
    }
    assert!("Prism_Daylight".parse::<Theme>().is_err());
    assert_eq!(Theme::normalize(""), Theme::PrismDaylight);
    assert_eq!(Theme::normalize("neon"), Theme::PrismDaylight);
}

#[test]
fn kinds_keep_their_stored_names() {
    for kind in [Kind::Birthday, Kind::Anniversary] {
        assert_eq!(kind.as_str().parse::<Kind>(), Ok(kind));
    }
    assert!("debut".parse::<Kind>().is_err());
    assert_eq!(PageKind::Empty.as_str(), "empty");
    assert_eq!(PageKind::Birthday.as_str(), "birthday");
    assert_eq!(PageKind::Anniversary.as_str(), "anniversary");
}

type PageShape = (PageKind, Vec<i32>);

fn entry(day: i32, kind: Kind) -> Entry {
    Entry {
        day,
        kind,
        ordinal: day,
        member: None,
    }
}

#[test]
fn pages_split_birthdays_first_and_keep_entry_order() {
    let empty = split_pages(Vec::new());
    assert_eq!(empty.len(), 1);
    assert_eq!(empty[0].kind, PageKind::Empty);
    assert_eq!(empty[0].entries, []);
    let mixed = split_pages(vec![
        entry(9, Kind::Anniversary),
        entry(4, Kind::Birthday),
        entry(1, Kind::Anniversary),
        entry(2, Kind::Birthday),
    ]);
    let shape: Vec<PageShape> = mixed
        .iter()
        .map(|p| (p.kind, p.entries.iter().map(|e| e.day).collect()))
        .collect();
    assert_eq!(
        shape,
        [
            (PageKind::Birthday, vec![4, 2]),
            (PageKind::Anniversary, vec![9, 1]),
        ]
    );
    let only = split_pages(vec![entry(3, Kind::Anniversary)]);
    assert_eq!(only.len(), 1);
    assert_eq!(only[0].kind, PageKind::Anniversary);
}

fn page(entries: Vec<Entry>, empty_text: &str, unknown_name: &str) -> Page {
    Page {
        year: 2026,
        month: Month::June,
        kind: PageKind::Birthday,
        theme: Theme::PrismDaylight,
        entries,
        empty_text: empty_text.to_owned(),
        unknown_name: unknown_name.to_owned(),
    }
}

fn member(short: &str, name_ko: &str, name: &str) -> Member {
    Member {
        short_korean_name: short.to_owned(),
        name_ko: name_ko.to_owned(),
        name: name.to_owned(),
        unit: None,
        photo: None,
    }
}

#[test]
fn names_fall_back_through_korean_then_original_then_unknown() {
    let with = |m: Option<Member>| Entry {
        member: m,
        ..entry(5, Kind::Birthday)
    };
    let p = page(
        vec![
            with(Some(member("페코라", "우사다 페코라", "Usada Pekora"))),
            with(Some(member("", "모리 칼리오페", "Mori Calliope"))),
            with(Some(member("", "", "兎田ぺこら"))),
            with(Some(member("", "", ""))),
            with(None),
        ],
        "",
        "",
    );
    let spec = Spec::new(&p);
    let names: Vec<(&str, &str)> = spec
        .entries
        .iter()
        .map(|c| (c.short_name.as_str(), c.full_name.as_str()))
        .collect();
    assert_eq!(
        names,
        [
            ("페코라", "우사다 페코라"),
            ("모리 칼리오페", "모리 칼리오페"),
            ("兎田ぺこら", "兎田ぺこら"),
            (DEFAULT_UNKNOWN_NAME, DEFAULT_UNKNOWN_NAME),
            (DEFAULT_UNKNOWN_NAME, DEFAULT_UNKNOWN_NAME),
        ]
    );
    assert_eq!(spec.empty, DEFAULT_EMPTY_TEXT);
    let custom = page(vec![with(None)], "없음", "누군가");
    let spec = Spec::new(&custom);
    assert_eq!(spec.entries[0].short_name, "누군가");
    assert_eq!(spec.empty, "없음");
}

#[test]
fn days_outside_one_to_thirty_one_are_not_drawn() {
    let p = page(
        [0, 1, 31, 32, -3]
            .into_iter()
            .map(|d| entry(d, Kind::Birthday))
            .collect(),
        "",
        "",
    );
    let spec = Spec::new(&p);
    let days: Vec<i32> = group_by_day(&spec.entries).into_keys().collect();
    assert_eq!(days, [1, 31]);
}

#[test]
fn render_produces_a_full_size_png() {
    let case = cases::find("kurokami-anniv");
    let png = renderer().render(&cases::page(&case)).expect("render");
    let img = hololive_render::golden::decode_page(&png);
    assert_eq!((img.width(), img.height()), (2880, 3840));
}

fn translucent_png(width: u32, height: u32) -> Vec<u8> {
    let rgba: Vec<u8> = (0..height)
        .flat_map(|y| (0..width).map(move |x| (x, y)))
        .flat_map(|(x, y)| {
            let a = u8::try_from((x * 7 + y * 3) % 256).expect("alpha");
            [200, u8::try_from(y % 256).expect("green"), 40, a]
        })
        .collect();
    let mut out = Vec::new();
    let mut encoder = png::Encoder::new(&mut out, width, height);
    encoder.set_color(png::ColorType::Rgba);
    encoder.set_depth(png::BitDepth::Eight);
    let mut writer = encoder.write_header().expect("png header");
    writer.write_image_data(&rgba).expect("png data");
    writer.finish().expect("png finish");
    out
}

#[test]
fn decoded_photos_render_on_prism_and_poster_pages() {
    let img = decode(&translucent_png(301, 97), Format::Png).expect("decode");
    let photo = Arc::new(Photo::from_rgba8(img.width, img.height, &img.pixels).expect("photo"));
    let with_photo = |day: i32| Entry {
        member: Some(Member {
            photo: Some(Arc::clone(&photo)),
            ..member("페코라", "우사다 페코라", "Usada Pekora")
        }),
        ..entry(day, Kind::Birthday)
    };
    for theme in [Theme::PrismDaylight, Theme::HoloStage] {
        let p = Page {
            theme,
            ..page(vec![with_photo(3), with_photo(3), with_photo(9)], "", "")
        };
        let png = renderer().render(&p).expect("render");
        let out = hololive_render::golden::decode_page(&png);
        assert_eq!((out.width(), out.height()), (2880, 3840), "{theme:?}");
    }
}

#[test]
fn png_error_retains_the_encoder_source() {
    let error = RenderError::from(png::EncodingError::IoError(std::io::Error::other(
        "write failed",
    )));
    let source = error.source().expect("encode error");
    assert!(
        matches!(source.downcast_ref::<png::EncodingError>(), Some(png::EncodingError::IoError(e)) if e.to_string()=="write failed")
    );
}
