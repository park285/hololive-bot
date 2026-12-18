use std::sync::Arc;

use cache::concurrent::ConcurrentSieveCache;
use cache::sieve::Limits;
use hololive_render::draw::canvas::Canvas;
use hololive_render::draw::image::Backdrop;

use super::prepare::View;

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
        super::koyori::CHANNEL_ID => Poster {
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

    #[cfg(test)]
    pub fn stats(&self) -> (usize, usize) {
        self.0.with_read(|cache| (cache.len(), cache.bytes()))
    }

    #[cfg(test)]
    pub fn entry_bytes(&self, key: Theme) -> Option<usize> {
        self.0.peek_with(&key, |backdrop| backdrop.bytes())
    }

    pub fn paint(&self, key: Theme, c: &mut Canvas<'_>, v: &View<'_>) {
        let bg = Background { cache: self, key };
        match key {
            Theme::Tsuzuri => super::tsuzuri::render(c, v, bg),
            Theme::TsuzuriPostageDiary => super::tsuzuri_rich::diary::render(c, v, bg),
            Theme::TsuzuriAirmailEnvelope => super::tsuzuri_rich::airmail::render(c, v, bg),
            Theme::TsuzuriRoyalPostUniform => super::tsuzuri_rich::royal::render(c, v, bg),
            Theme::Kyoko => super::kyoko::render(c, v, bg),
            Theme::KyokoPolishedLight => {
                super::kyoko_polished::render(c, v, &super::kyoko_polished::LIGHT, bg);
            }
            Theme::KyokoPolishedDark => {
                super::kyoko_polished::render(c, v, &super::kyoko_polished::DARK, bg);
            }
            Theme::Sopia => super::sopia::render(c, v, bg),
            Theme::SopiaPastelOrbit => super::sopia_rich::pastel::render(c, v, bg),
            Theme::SopiaDeepSpaceHud => super::sopia_rich::hud::render(c, v, bg),
            Theme::SopiaCyberSciencePop => super::sopia_rich::cyber::render(c, v, bg),
            Theme::Mela => super::mela::render(c, v, bg),
            Theme::MelaAquaMatsuri => super::mela_rich::aqua::render(c, v, bg),
            Theme::MelaHikeshiNight => super::mela_rich::hikeshi::render(c, v, bg),
            Theme::MelaDualToneShrine => super::mela_rich::shrine::render(c, v, bg),
            Theme::Koyori => super::koyori::candy::render(c, v, bg),
            Theme::KoyoriAsakoyoMorning => super::koyori::morning::render(c, v, bg),
            Theme::KoyoriEditorialPink => super::koyori::editorial::render(c, v, bg),
            Theme::KoyoriDreamSpark => super::koyori::dream_spark::render(c, v, bg),
            Theme::KoyoriLabcoatEditorial => super::koyori::labcoat::render(c, v, bg),
            Theme::KoyoriLabChalkboard => super::koyori::chalkboard::render(c, v, bg),
            Theme::Fallback => super::fallback::render(c, v),
        }
    }
}
