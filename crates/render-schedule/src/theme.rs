use std::sync::Arc;

use cache::concurrent::ConcurrentSieveCache;
use cache::sieve::Limits;
use hololive_render::draw::canvas::Canvas;
use hololive_render::draw::image::Backdrop;

#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum Theme {
    Fallback,
    Tsuzuri,
    TsuzuriPostageDiary,
    TsuzuriAirmailEnvelope,
    TsuzuriRoyalPostUniform,
    Kyoko,
    KyokoPolishedLight,
    KyokoPolishedDark,
    Sopia,
    SopiaPastelOrbit,
    SopiaDeepSpaceHud,
    SopiaCyberSciencePop,
    Mela,
    MelaAquaMatsuri,
    MelaHikeshiNight,
    MelaDualToneShrine,
    Koyori,
    KoyoriAsakoyoMorning,
    KoyoriEditorialPink,
    KoyoriDreamSpark,
    KoyoriLabcoatEditorial,
    KoyoriLabChalkboard,
}

pub const ORIGINAL_VARIANT: &str = "original";

struct Poster {
    original: Theme,
    variants: &'static [(&'static str, Theme)],
}

fn poster(channel_id: &str) -> Option<Poster> {
    let p = match channel_id {
        "UCy9mgxB8pn2C4aNK_MPthDQ" => Poster {
            original: Theme::Tsuzuri,
            variants: &[
                ("postage-diary", Theme::TsuzuriPostageDiary),
                ("airmail-envelope", Theme::TsuzuriAirmailEnvelope),
                ("royal-post-uniform", Theme::TsuzuriRoyalPostUniform),
            ],
        },
        "UCSjQDxud2HkAO2DVD3lwxmw" => Poster {
            original: Theme::Kyoko,
            variants: &[
                ("polished-light", Theme::KyokoPolishedLight),
                ("polished-dark", Theme::KyokoPolishedDark),
            ],
        },
        "UCROQtXcp2loQEmvpe5rhJzQ" => Poster {
            original: Theme::Sopia,
            variants: &[
                ("pastel-orbit", Theme::SopiaPastelOrbit),
                ("deep-space-hud", Theme::SopiaDeepSpaceHud),
                ("cyber-science-pop", Theme::SopiaCyberSciencePop),
            ],
        },
        "UC8eitCE9Z6EwUCs-VUi1blg" => Poster {
            original: Theme::Mela,
            variants: &[
                ("aqua-matsuri", Theme::MelaAquaMatsuri),
                ("hikeshi-night", Theme::MelaHikeshiNight),
                ("dual-tone-shrine", Theme::MelaDualToneShrine),
            ],
        },
        "UC6eWCld0KwmyHFbAqK3V-Rw" => Poster {
            original: Theme::Koyori,
            variants: &[
                ("asakoyo-morning", Theme::KoyoriAsakoyoMorning),
                ("editorial-pink", Theme::KoyoriEditorialPink),
                ("dream-spark", Theme::KoyoriDreamSpark),
                ("labcoat-editorial", Theme::KoyoriLabcoatEditorial),
                ("lab-chalkboard", Theme::KoyoriLabChalkboard),
            ],
        },
        _ => return None,
    };
    Some(p)
}

pub fn theme_for(channel_id: &str) -> Theme {
    poster(channel_id).map_or(Theme::Fallback, |p| p.original)
}

pub fn poster_variants(channel_id: &str) -> impl Iterator<Item = (&'static str, Theme)> {
    poster(channel_id).into_iter().flat_map(|p| {
        std::iter::once((ORIGINAL_VARIANT, p.original)).chain(p.variants.iter().copied())
    })
}

pub struct Backgrounds(ConcurrentSieveCache<Theme, Arc<Backdrop>>);

pub struct Background<'a> {
    cache: &'a Backgrounds,
    key: Theme,
}

impl Background<'_> {
    pub fn paint(self, canvas: &mut Canvas<'_>, draw: impl FnOnce(&mut Canvas<'_>)) {
        let mut painted = false;
        let backdrop = self.cache.0.get_or_insert_weighted(
            self.key,
            |image| image.bytes(),
            || {
                draw(canvas);
                painted = true;
                Arc::new(Backdrop::capture(&canvas.img))
            },
        );
        if !painted {
            backdrop.paint(&mut canvas.img);
        }
    }
}

pub const BACKDROP_CACHE_ENTRIES: usize = 24;
pub const BACKDROP_CACHE_BYTES: usize = 56 << 20;

impl Backgrounds {
    pub fn new() -> Self {
        Self(ConcurrentSieveCache::new(Limits::with_bytes(
            BACKDROP_CACHE_ENTRIES,
            BACKDROP_CACHE_BYTES,
        )))
    }

    pub const fn for_theme(&self, key: Theme) -> Background<'_> {
        Background { cache: self, key }
    }
}

#[cfg(test)]
mod tests;
