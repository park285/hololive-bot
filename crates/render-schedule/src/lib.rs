#![expect(
    clippy::suboptimal_flops,
    reason = "layout and raster math keeps explicit multiplications and additions"
)]
#![expect(
    clippy::unreadable_literal,
    reason = "palette colours are written as RRGGBB hex literals and Unicode code points"
)]
#![expect(
    clippy::many_single_char_names,
    reason = "geometry uses conventional x, y, w, h, r, s, t coordinate names"
)]
#![expect(
    clippy::while_float,
    reason = "curve and pattern stepping accumulates float deltas across geometry loops"
)]

mod card;
mod fallback;
mod koyori;
mod kyoko;
mod kyoko_polished;
mod layout;
mod mela;
mod mela_rich;
mod prepare;
mod shapes;
mod smartrows;
mod sopia;
mod sopia_rich;
mod theme;
mod tsuzuri;
mod tsuzuri_rich;

use std::sync::Arc;

use hololive_render::draw::canvas::Canvas;
use hololive_render::draw::encode_png;
use hololive_render::draw::image::Image;
use hololive_render::draw::text::{Fallback, Fonts};

use self::theme::Theme;

pub use card::{Card, InvalidCard, Item, ItemError, MAX_ITEMS, RenderError, Status};
pub use hololive_render::draw::MAX_CONCURRENT_RENDERS;
pub use hololive_render::draw::text::{FontError, FontSet};
pub use prepare::same_text;

#[cfg(test)]
mod tests;

pub const MAX_PAGE_BYTES: usize = 20 << 20;

#[must_use]
pub fn variants(channel_id: &str) -> Vec<&'static str> {
    theme::poster_variants(channel_id)
        .map(|(name, _)| name)
        .collect()
}

fn variant_of(card: &Card) -> Option<&str> {
    card.variant.as_deref().filter(|v| !v.is_empty())
}

fn classic_theme(card: &Card) -> Result<Theme, RenderError> {
    let Some(variant) = variant_of(card) else {
        return Ok(theme::theme_for(&card.channel_id));
    };
    theme::poster_variants(&card.channel_id)
        .find(|(name, _)| *name == variant)
        .map(|(_, t)| t)
        .ok_or_else(|| {
            RenderError::InvalidCard(InvalidCard::UnknownVariant {
                variant: variant.to_owned(),
            })
        })
}

pub struct Renderer {
    fonts: Arc<FontSet>,
    backgrounds: theme::Backgrounds,
}

impl Renderer {
    pub fn new() -> Result<Self, FontError> {
        Ok(Self::with_fonts(Arc::new(FontSet::load()?)))
    }

    #[must_use]
    pub fn with_fonts(fonts: Arc<FontSet>) -> Self {
        Self {
            fonts,
            backgrounds: theme::Backgrounds::new(),
        }
    }

    pub fn render(&self, card: &Card) -> Result<Vec<u8>, RenderError> {
        let out = encode_png(&self.paint_classic(card)?)?;
        if out.len() > MAX_PAGE_BYTES {
            return Err(RenderError::Budget);
        }
        Ok(out)
    }

    fn paint_canvas<'a>(
        &self,
        card: &Card,
        fonts: &'a Fonts<'a>,
        canvas: impl FnOnce(&'a Fonts<'a>) -> Canvas<'a>,
    ) -> Result<Canvas<'a>, RenderError> {
        let theme = classic_theme(card)?;
        let view = prepare::prepare(card, &|c| fonts.covers(c))?;
        let mut canvas = canvas(fonts);
        self.paint_theme(theme, &mut canvas, &view);
        Ok(canvas)
    }

    fn paint_theme(&self, theme: Theme, c: &mut Canvas<'_>, v: &prepare::View<'_>) {
        let bg = self.backgrounds.for_theme(theme);
        match theme {
            Theme::Tsuzuri => tsuzuri::render(c, v, bg),
            Theme::TsuzuriPostageDiary => tsuzuri_rich::diary::render(c, v, bg),
            Theme::TsuzuriAirmailEnvelope => tsuzuri_rich::airmail::render(c, v, bg),
            Theme::TsuzuriRoyalPostUniform => tsuzuri_rich::royal::render(c, v, bg),
            Theme::Kyoko => kyoko::render(c, v, bg),
            Theme::KyokoPolishedLight => kyoko_polished::render(c, v, &kyoko_polished::LIGHT, bg),
            Theme::KyokoPolishedDark => kyoko_polished::render(c, v, &kyoko_polished::DARK, bg),
            Theme::Sopia => sopia::render(c, v, bg),
            Theme::SopiaPastelOrbit => sopia_rich::pastel::render(c, v, bg),
            Theme::SopiaDeepSpaceHud => sopia_rich::hud::render(c, v, bg),
            Theme::SopiaCyberSciencePop => sopia_rich::cyber::render(c, v, bg),
            Theme::Mela => mela::render(c, v, bg),
            Theme::MelaAquaMatsuri => mela_rich::aqua::render(c, v, bg),
            Theme::MelaHikeshiNight => mela_rich::hikeshi::render(c, v, bg),
            Theme::MelaDualToneShrine => mela_rich::shrine::render(c, v, bg),
            Theme::Koyori => koyori::candy::render(c, v, bg),
            Theme::KoyoriAsakoyoMorning => koyori::morning::render(c, v, bg),
            Theme::KoyoriEditorialPink => koyori::editorial::render(c, v, bg),
            Theme::KoyoriDreamSpark => koyori::dream_spark::render(c, v, bg),
            Theme::KoyoriLabcoatEditorial => koyori::labcoat::render(c, v, bg),
            Theme::KoyoriLabChalkboard => koyori::chalkboard::render(c, v, bg),
            Theme::Fallback => fallback::render(c, v),
        }
    }

    fn paint_classic(&self, card: &Card) -> Result<Image, RenderError> {
        let fonts = Fonts::new(&self.fonts, Fallback::ScheduleCard);
        Ok(self.paint_canvas(card, &fonts, Canvas::card)?.img)
    }
}
