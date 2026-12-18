use std::error::Error;

use super::cases::{date, photo};
use super::renderer;
use super::week::{planned, week};
use crate::draw::image::{Image, PixelRect};
use crate::schedulecard::theme::{BACKDROP_CACHE_BYTES, Theme};
use crate::schedulecard::{
    Card, InvalidCard, Item, ItemError, MAX_PAGE_BYTES, RenderError, Renderer, Status,
    classic_theme, variants,
};
use crate::{Photo, PhotoSizeError};

const KYOKO: &str = "UCSjQDxud2HkAO2DVD3lwxmw";
const KOYORI: &str = "UC6eWCld0KwmyHFbAqK3V-Rw";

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
    assert_eq!(
        variants(KOYORI),
        [
            "original",
            "asakoyo-morning",
            "editorial-pink",
            "dream-spark",
            "labcoat-editorial",
            "lab-chalkboard"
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
fn classic_theme_resolves_koyori_variants() {
    let resolved = [
        (None, Theme::Koyori),
        (Some(""), Theme::Koyori),
        (Some("original"), Theme::Koyori),
        (Some("asakoyo-morning"), Theme::KoyoriAsakoyoMorning),
        (Some("editorial-pink"), Theme::KoyoriEditorialPink),
        (Some("dream-spark"), Theme::KoyoriDreamSpark),
        (Some("labcoat-editorial"), Theme::KoyoriLabcoatEditorial),
        (Some("lab-chalkboard"), Theme::KoyoriLabChalkboard),
    ];
    for (variant, want) in resolved {
        let theme = classic_theme(&poster_card(KOYORI, variant)).expect("offered koyori variant");
        assert_eq!(theme, want, "{variant:?}");
    }
    for variant in ["pastel-orbit", "unknown"] {
        let err =
            classic_theme(&poster_card(KOYORI, Some(variant))).expect_err("unoffered variant");
        assert!(matches!(
            err,
            RenderError::InvalidCard(InvalidCard::UnknownVariant { variant: ref v }) if v == variant
        ));
    }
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
fn portrait_card_draws_directly_at_full_resolution() {
    use crate::draw::canvas::Canvas;
    use crate::draw::text::{Fallback, Fonts};
    let fonts = Fonts::new(&renderer().fonts, Fallback::ScheduleCard);
    let c = Canvas::card(&fonts);
    assert_eq!((c.img.width(), c.img.height()), (2880, 3840));
    assert!((c.w - 1080.0).abs() < 1e-9 && (c.h - 1440.0).abs() < 1e-9);
    assert!((c.w * c.s - 2880.0).abs() < 1e-9 && (c.h * c.s - 3840.0).abs() < 1e-9);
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
    assert_eq!(
        Image::new(PixelRect::new(10, 10, 5, 5)).pixels,
        Vec::<u8>::new()
    );
    assert_eq!(
        Image::new(PixelRect::new(0, 0, 0, 0)).pixels,
        Vec::<u8>::new()
    );
}

#[test]
fn classic_png_matches_the_full_resolution_canvas() {
    let card = week(vec![planned(10, "20:00", "방송")]);
    let png = renderer().render(&card).expect("render");
    assert!(png.len() <= MAX_PAGE_BYTES);
    let image = crate::golden::decode_page(&png);
    let expected = renderer().paint_classic(&card).expect("paint");
    assert_eq!(image.pixels.len(), expected.pixels.len());
    assert!(image.pixels == expected.pixels);
}

#[test]
fn cached_backgrounds_keep_dynamic_content_and_designs_separate() {
    let renderer = Renderer::new().expect("renderer");
    let mut first = super::cases::card(&super::cases::find("sopia-3x4"));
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
    let mut kyoko = super::cases::card(&super::cases::find("kyoko-3x4"));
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
    let mut koyori = super::cases::card(&super::cases::find("koyori-lab-chalkboard"));
    let koyori_first = renderer.render(&koyori).expect("koyori first");
    koyori.member_name = "코요리 테스트".to_owned();
    koyori.photo = None;
    koyori.items.clear();
    let koyori_changed = renderer.render(&koyori).expect("koyori changed");
    assert_ne!(koyori_first, koyori_changed);
    assert_eq!(koyori_changed, fresh.render(&koyori).expect("fresh koyori"));
}

#[test]
fn all_cached_backdrops_fit_within_cache_limits() {
    let renderer = Renderer::new().expect("renderer");
    let channels = [
        super::cases::TSUZURI,
        super::cases::KYOKO,
        super::cases::SOPIA,
        super::cases::MELA,
        KOYORI,
    ];
    let mut expected = 0usize;
    for channel in channels {
        for variant in variants(channel) {
            let card = poster_card(channel, Some(variant));
            let theme = classic_theme(&card).expect("theme");
            let _ = renderer.paint_classic(&card).expect("paint");
            let size = renderer
                .backgrounds
                .entry_bytes(theme)
                .expect("cached backdrop");
            assert!(size > 0, "{theme:?}: non-empty backdrop");
            expected += 1;
        }
    }
    let (entries, total_bytes) = renderer.backgrounds.stats();
    assert_eq!(entries, expected);
    assert!(
        total_bytes <= BACKDROP_CACHE_BYTES,
        "cached backdrops {total_bytes} exceed {BACKDROP_CACHE_BYTES}"
    );
}

#[test]
fn koyori_variants_isolate_backdrops_and_handle_edge_states() {
    let cached = Renderer::new().expect("cached");
    let fresh = Renderer::new().expect("fresh");
    let edge_items = vec![
        Item {
            note: "리허설".to_owned(),
            highlight: true,
            ..Item::new(date(6), Status::Off)
        },
        planned(8, "20:00", "방송"),
    ];
    for variant in variants(KOYORI) {
        let mut card = poster_card(KOYORI, Some(variant));
        card.week_start = date(5);
        card.week_end = date(11);
        card.member_name = "하쿠이 코요리 (Hakui Koyori) 연구실".to_owned();
        card.items.clone_from(&edge_items);
        card.photo = Some(photo());
        let with_photo = cached.paint_classic(&card).expect("with photo");
        card.photo = None;
        card.member_name = "하쿠이 코요리".to_owned();
        let no_photo = cached.paint_classic(&card).expect("without photo");
        assert_ne!(
            with_photo.pixels, no_photo.pixels,
            "{variant}: photo isolation"
        );
        let fresh_img = fresh.paint_classic(&card).expect("fresh");
        assert_eq!(
            no_photo.pixels, fresh_img.pixels,
            "{variant}: backdrop isolation"
        );
    }
}

#[test]
fn provisional_card_renders_distinct_png_across_custom_themes() {
    let renderer = renderer();
    for name in [
        "tsuzuri-3x4",
        "kyoko-3x4",
        "sopia-3x4",
        "mela-3x4",
        "koyori-3x4",
        "koyori-asakoyo-morning",
        "koyori-editorial-pink",
        "koyori-dream-spark",
        "koyori-labcoat-editorial",
        "koyori-lab-chalkboard",
    ] {
        let confirmed = super::cases::card(&super::cases::find(name));
        let mut collected = confirmed.clone();
        collected.provisional = true;
        let confirmed_png = renderer.render(&confirmed).expect("confirmed render");
        let collected_png = renderer.render(&collected).expect("collected render");
        assert_ne!(confirmed_png, collected_png, "{name}");
    }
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

fn crowded(per_day: u8) -> Vec<Item> {
    let template = super::cases::overflow().swap_remove(0);
    (5..=11)
        .flat_map(|d| {
            let template = template.clone();
            (0..per_day).map(move |i| Item {
                day: date(d),
                start: format!("{:02}:10", 8 + i),
                ..template.clone()
            })
        })
        .collect()
}

#[test]
fn dense_overflow_cards_render_within_budget_across_all_layout_families() {
    let r = renderer();
    for (channel, variant) in [
        (super::cases::FALLBACK, None),
        (super::cases::TSUZURI, None),
        (super::cases::TSUZURI, Some("airmail-envelope")),
        (KYOKO, None),
        (KYOKO, Some("polished-light")),
        (super::cases::SOPIA, None),
        (super::cases::SOPIA, Some("pastel-orbit")),
        (super::cases::MELA, None),
        (super::cases::MELA, Some("aqua-matsuri")),
        (KOYORI, None),
        (KOYORI, Some("editorial-pink")),
    ] {
        for items in [super::cases::overflow(), crowded(10)] {
            let mut card = poster_card(channel, variant);
            card.week_start = date(5);
            card.week_end = date(11);
            card.items = items;
            super::super::layout::FLOOR_MISSES.with(|misses| misses.set(0));
            let png = r.render(&card).expect("overflow render");
            assert!(png.len() <= MAX_PAGE_BYTES, "{channel} {variant:?}");
            assert_eq!(
                super::super::layout::FLOOR_MISSES.with(std::cell::Cell::get),
                0,
                "{channel} {variant:?}"
            );
        }
    }
}
