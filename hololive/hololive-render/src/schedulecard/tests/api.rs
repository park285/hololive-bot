use std::error::Error;

use super::renderer;
use super::week::{planned, week};
use crate::draw::image::{IRect, Image};
use crate::schedulecard::theme::Theme;
use crate::schedulecard::{
    Card, InvalidCard, ItemError, MAX_PAGE_BYTES, RenderError, Renderer, classic_theme, variants,
};
use crate::{Photo, PhotoSizeError};

const KYOKO: &str = "UCSjQDxud2HkAO2DVD3lwxmw";

#[test]
fn renderer_is_shareable_across_blocking_tasks() {
    const fn shareable<T: Send + Sync + 'static>() {}
    shareable::<Renderer>();
}

#[test]
fn classic_offers_all_poster_designs() {
    assert_eq!(
        variants(KYOKO),
        ["original", "polished-light", "polished-dark"]
    );
    assert_eq!(
        variants("UCROQtXcp2loQEmvpe5rhJzQ"),
        [
            "original",
            "pastel-orbit",
            "deep-space-hud",
            "cyber-science-pop"
        ]
    );
    assert_eq!(
        variants("UC8eitCE9Z6EwUCs-VUi1blg"),
        [
            "original",
            "aqua-matsuri",
            "hikeshi-night",
            "dual-tone-shrine"
        ]
    );
    assert_eq!(
        variants("UCy9mgxB8pn2C4aNK_MPthDQ"),
        [
            "original",
            "postage-diary",
            "airmail-envelope",
            "royal-post-uniform"
        ]
    );
    assert_eq!(variants("UC-unknown"), [] as [&str; 0]);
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
        let theme = classic_theme(&poster_card(KYOKO, variant)).expect("offered variant");
        assert_eq!(theme, want, "{variant:?}");
    }
    let rejected = [
        (KYOKO, "pastel-orbit"),
        (KYOKO, "unknown"),
        ("UC-unknown", "original"),
    ];
    for (channel, variant) in rejected {
        let err =
            classic_theme(&poster_card(channel, Some(variant))).expect_err("unoffered variant");
        assert!(matches!(
            err,
            RenderError::InvalidCard(InvalidCard::UnknownVariant { variant: ref v }) if v == variant
        ));
    }
    assert_eq!(
        classic_theme(&poster_card("", None)).ok(),
        Some(Theme::Fallback)
    );
}

#[test]
fn rendering_rejects_unknown_variants() {
    let r = renderer();
    let unknown = poster_card(KYOKO, Some("unknown"));
    assert!(matches!(
        r.render(&unknown),
        Err(RenderError::InvalidCard(InvalidCard::UnknownVariant { .. }))
    ));
}

#[test]
fn all_card_layouts_have_the_same_backing_dimensions() {
    use crate::draw::canvas::{Canvas, Layout};
    use crate::draw::text::{Fallback, Fonts};
    let fonts = Fonts::new(&renderer().fonts, Fallback::ScheduleCard);
    for layout in [Layout::Standard, Layout::Poster] {
        let c = Canvas::card(&fonts, layout);
        assert_eq!((c.img.width(), c.img.height()), (2560, 1440));
        assert!((c.w * c.s - 2560.0).abs() < 1e-9 && (c.h * c.s - 1440.0).abs() < 1e-9);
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
fn classic_png_matches_the_full_resolution_canvas() {
    let card = week(vec![planned(10, "20:00", "방송")]);
    let png = renderer().render(&card).expect("render");
    assert!(png.len() <= MAX_PAGE_BYTES);
    let image = crate::golden::decode_page(&png);
    let expected = renderer().paint_classic(&card).expect("paint");
    assert_eq!(image.pix.len(), expected.pix.len());
    assert!(image.pix == expected.pix);
}

#[test]
fn cached_backgrounds_keep_dynamic_content_and_designs_separate() {
    let renderer = Renderer::new().expect("renderer");
    let mut first = super::cases::card(&super::cases::find("sopia-16x9"));
    let original = renderer.render(&first).expect("first card");
    first.member_name = "다른 이름".to_owned();
    first.photo = None;
    first.items.clear();
    let changed = renderer.render(&first).expect("new content");
    assert_ne!(original, changed);
    let fresh = Renderer::new().expect("renderer");
    assert_eq!(changed, fresh.render(&first).expect("fresh card"));
    let alternate = super::cases::card(&super::cases::find("sopia-pastel-orbit"));
    let variant = renderer.render(&alternate).expect("variant");
    assert_eq!(variant, fresh.render(&alternate).expect("fresh variant"));
    let mut kyoko = super::cases::card(&super::cases::find("kyoko-16x9"));
    let with_photo = renderer.render(&kyoko).expect("with photo");
    kyoko.photo = None;
    let without_photo = renderer.render(&kyoko).expect("without photo");
    assert_ne!(with_photo, without_photo);
    assert_eq!(
        without_photo,
        Renderer::new()
            .expect("fonts")
            .render(&kyoko)
            .expect("fresh")
    );
}

#[test]
fn both_png_errors_retain_the_encoder_source() {
    let cause = || png::EncodingError::IoError(std::io::Error::other("write failed"));
    let calendar = crate::calendar::RenderError::from(cause());
    let schedule = RenderError::from(cause());
    for error in [&calendar as &dyn Error, &schedule as &dyn Error] {
        let source = error.source().expect("encode error");
        assert!(
            matches!(source.downcast_ref::<png::EncodingError>(), Some(png::EncodingError::IoError(e)) if e.to_string()=="write failed")
        );
    }
}
