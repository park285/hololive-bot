use std::error::Error;

use super::renderer;
use super::week::{day, planned, week};
use crate::draw::image::{IRect, Image};
use crate::schedulecard::theme::Theme;
use crate::schedulecard::{
    Card, Format, InvalidCard, ItemError, MAX_PAGE_BYTES, RenderError, Renderer, Template,
    classic_theme, orbit_period, variants,
};
use crate::{Photo, PhotoSizeError};

const KYOKO: &str = "UCSjQDxud2HkAO2DVD3lwxmw";

#[test]
fn renderer_is_shareable_across_blocking_tasks() {
    const fn shareable<T: Send + Sync + 'static>() {}
    shareable::<Renderer>();
}

#[test]
fn formats_templates_and_statuses_round_trip_through_their_names() {
    for f in [
        Format::Landscape16x9,
        Format::Landscape4x3,
        Format::Portrait3x4,
    ] {
        assert_eq!(f.as_str().parse::<Format>(), Ok(f));
    }
    assert!("1x1".parse::<Format>().is_err());
    assert_eq!(Format::Landscape16x9.size(), (1600, 900));
    assert_eq!(Format::Landscape4x3.size(), (1440, 1080));
    assert_eq!(Format::Portrait3x4.size(), (1080, 1440));
    assert_eq!("orbit".parse::<Template>(), Ok(Template::Orbit));
}

#[test]
fn posters_are_offered_only_for_portrait_classic_cards() {
    let classic = |channel| variants(channel, Format::Portrait3x4, Template::Classic);
    assert_eq!(
        classic(KYOKO),
        ["original", "polished-light", "polished-dark"]
    );
    assert_eq!(
        classic("UCROQtXcp2loQEmvpe5rhJzQ"),
        [
            "original",
            "pastel-orbit",
            "deep-space-hud",
            "cyber-science-pop"
        ]
    );
    assert_eq!(
        classic("UC8eitCE9Z6EwUCs-VUi1blg"),
        [
            "original",
            "aqua-matsuri",
            "hikeshi-night",
            "dual-tone-shrine"
        ]
    );
    assert_eq!(
        classic("UCy9mgxB8pn2C4aNK_MPthDQ"),
        [
            "original",
            "postage-diary",
            "airmail-envelope",
            "royal-post-uniform"
        ]
    );
    let none = [
        (KYOKO, Format::Landscape16x9, Template::Classic),
        (KYOKO, Format::Landscape4x3, Template::Classic),
        (KYOKO, Format::Portrait3x4, Template::Orbit),
        ("UC-unknown", Format::Portrait3x4, Template::Classic),
    ];
    for (channel, format, template) in none {
        assert_eq!(
            variants(channel, format, template),
            Vec::<&str>::new(),
            "{channel} {format:?} {template:?}"
        );
    }
}

fn poster_card(channel: &str, variant: Option<&str>) -> Card {
    Card {
        channel_id: channel.to_owned(),
        variant: variant.map(str::to_owned),
        ..week(Vec::new())
    }
}

#[test]
fn classic_theme_resolves_only_offered_variants() {
    let resolved = [
        (None, Theme::Kyoko),
        (Some(""), Theme::Kyoko),
        (Some("original"), Theme::Kyoko),
        (Some("polished-light"), Theme::KyokoPolishedLight),
        (Some("polished-dark"), Theme::KyokoPolishedDark),
    ];
    for (variant, want) in resolved {
        let theme = classic_theme(&poster_card(KYOKO, variant), Format::Portrait3x4)
            .expect("offered variant");
        assert_eq!(theme, want, "{variant:?}");
    }
    let rejected = [
        (KYOKO, "pastel-orbit", Format::Portrait3x4),
        (KYOKO, "polished-dark", Format::Landscape16x9),
        (KYOKO, "unknown", Format::Portrait3x4),
        ("UC-unknown", "original", Format::Portrait3x4),
    ];
    for (channel, variant, format) in rejected {
        let err = classic_theme(&poster_card(channel, Some(variant)), format)
            .expect_err("unoffered variant");
        assert!(matches!(
            err,
            RenderError::InvalidCard(InvalidCard::UnknownVariant { variant: ref v, format: f }) if v == variant && f == format
        ));
    }
    assert_eq!(
        classic_theme(&poster_card("", None), Format::Landscape16x9).ok(),
        Some(Theme::Fallback)
    );
}

#[test]
fn orbit_rejects_variants_and_classic_rejects_unknown_ones() {
    let r = renderer();
    let card = poster_card(KYOKO, Some("polished-dark"));
    assert!(matches!(
        r.render_pages(&card, Format::Portrait3x4, Template::Orbit),
        Err(RenderError::InvalidCard(InvalidCard::OrbitVariant(v))) if v == "polished-dark"
    ));
    let unknown = poster_card(KYOKO, Some("unknown"));
    assert!(matches!(
        r.render_pages(&unknown, Format::Portrait3x4, Template::Classic),
        Err(RenderError::InvalidCard(InvalidCard::UnknownVariant { .. }))
    ));
}

#[test]
fn orbit_rejects_landscape_formats() {
    for format in [Format::Landscape16x9, Format::Landscape4x3] {
        assert!(matches!(
            renderer().render_pages(&week(Vec::new()), format, Template::Orbit),
            Err(RenderError::InvalidCard(InvalidCard::OrbitFormat(f))) if f == format
        ));
    }
}

#[test]
fn error_display_names_only_its_own_layer() {
    let err = RenderError::InvalidCard(InvalidCard::Item {
        number: 3,
        source: ItemError::PreviousStart(Box::new(ItemError::InvalidTime("30:00".to_owned()))),
    });
    let mut chain = vec![err.to_string()];
    let mut cur: Option<&dyn Error> = err.source();
    while let Some(e) = cur {
        chain.push(e.to_string());
        cur = e.source();
    }
    assert_eq!(
        chain,
        [
            "invalid schedule card",
            "item 3",
            "previous start",
            "invalid time \"30:00\""
        ]
    );
    assert_eq!(
        RenderError::Budget.to_string(),
        "schedule exceeds image budget"
    );
    assert!(RenderError::Budget.source().is_none());
}

#[test]
fn photo_bytes_must_match_the_dimensions() {
    assert_eq!(
        Photo::from_rgba8(2, 2, &[0; 15]),
        Err(PhotoSizeError {
            expected: 16,
            actual: 15
        })
    );
    assert!(Photo::from_rgba8(2, 2, &[255; 16]).is_ok());
}

#[test]
fn oversized_photo_dimensions_and_empty_images_are_handled_safely() {
    assert!(Photo::from_rgba8(u16::MAX, u16::MAX, &[]).is_err());
    let oversized_row = vec![0u8; 4097 * 4];
    assert!(Photo::from_rgba8(4097, 1, &oversized_row).is_err());
    assert!(Photo::from_rgba8(1, 4097, &oversized_row).is_err());
    assert_eq!(Image::new(IRect::new(10, 10, 5, 5)).pix, Vec::<u8>::new());
    assert_eq!(Image::new(IRect::new(0, 0, 0, 0)).pix, Vec::<u8>::new());
}

#[test]
fn orbit_period_adds_the_year_only_when_it_changes() {
    assert_eq!(orbit_period(day(9), day(15)), "2026. 11. 09 — 11. 15");
    let next = time::Date::from_calendar_date(2027, time::Month::January, 3).expect("date");
    let last = time::Date::from_calendar_date(2026, time::Month::December, 28).expect("date");
    assert_eq!(orbit_period(last, next), "2026. 12. 28 — 2027. 01. 03");
}

struct Jpeg {
    width: u16,
    height: u16,
    sampling: Vec<u8>,
    luma_dc_quant: u8,
}

fn segment_len(bytes: &[u8], i: usize) -> usize {
    usize::from(u16::from_be_bytes([bytes[i + 2], bytes[i + 3]]))
}

type Segment<'a> = (u8, &'a [u8]);

fn segments(bytes: &[u8]) -> Vec<Segment<'_>> {
    let mut out = Vec::new();
    let mut i = 2;
    while i + 4 <= bytes.len() && bytes[i] == 0xFF && bytes[i + 1] != 0xDA {
        let len = segment_len(bytes, i);
        out.push((bytes[i + 1], &bytes[i + 4..i + 2 + len]));
        i += 2 + len;
    }
    out
}

fn parse_jpeg(bytes: &[u8]) -> Jpeg {
    assert_eq!(bytes[..2], [0xFF, 0xD8]);
    assert_eq!(bytes[bytes.len() - 2..], [0xFF, 0xD9]);
    let mut out = Jpeg {
        width: 0,
        height: 0,
        sampling: Vec::new(),
        luma_dc_quant: 0,
    };
    for (marker, seg) in segments(bytes) {
        match marker {
            0xDB if seg[0] == 0 => out.luma_dc_quant = seg[1],
            0xC0 => {
                out.height = u16::from_be_bytes([seg[1], seg[2]]);
                out.width = u16::from_be_bytes([seg[3], seg[4]]);
                out.sampling = seg[6..].chunks(3).map(|c| c[1]).collect();
            }
            _ => {}
        }
    }
    out
}

#[test]
fn classic_card_is_a_quality_85_baseline_jpeg_with_420_chroma() {
    let card = week(vec![planned(10, "20:00", "방송")]);
    let jpeg = renderer()
        .render(&card, Format::Landscape16x9)
        .expect("render");
    assert!(jpeg.len() <= MAX_PAGE_BYTES);
    let info = parse_jpeg(&jpeg);
    assert_eq!((info.width, info.height), (1600, 900));
    assert_eq!(info.sampling, [0x22, 0x11, 0x11]);
    assert_eq!(info.luma_dc_quant, 5);
    let mut dec = zune_jpeg::JpegDecoder::new(std::io::Cursor::new(&jpeg));
    let pixels = dec.decode().expect("decodable jpeg");
    assert_eq!(pixels.len(), 1600 * 900 * 3);
}

#[test]
fn orbit_album_encodes_each_page_within_the_budget() {
    let pages = renderer()
        .render_pages(&week(Vec::new()), Format::Portrait3x4, Template::Orbit)
        .expect("render pages");
    assert_eq!(pages.len(), 1);
    let info = parse_jpeg(&pages[0]);
    assert_eq!((info.width, info.height), (1080, 1440));
    assert!(pages[0].len() <= MAX_PAGE_BYTES);
}
