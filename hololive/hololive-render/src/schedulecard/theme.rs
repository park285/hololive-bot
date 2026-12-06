use super::Format;
use super::prepare::View;
use crate::draw::canvas::Canvas;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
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
        _ => return None,
    };
    Some(p)
}

pub fn theme_for(channel_id: &str) -> Theme {
    poster(channel_id).map_or(Theme::Fallback, |p| p.original)
}

pub fn poster_variants(channel_id: &str, format: Format) -> Vec<(&'static str, Theme)> {
    let Some(p) = poster(channel_id).filter(|_| format == Format::Portrait3x4) else {
        return Vec::new();
    };
    let mut out = vec![(ORIGINAL_VARIANT, p.original)];
    out.extend_from_slice(p.variants);
    out
}

pub fn paint(theme: Theme, c: &mut Canvas<'_>, v: &View<'_>) {
    match theme {
        Theme::Tsuzuri => super::tsuzuri::render(c, v),
        Theme::TsuzuriPostageDiary => super::tsuzuri_rich::diary::render(c, v),
        Theme::TsuzuriAirmailEnvelope => super::tsuzuri_rich::airmail::render(c, v),
        Theme::TsuzuriRoyalPostUniform => super::tsuzuri_rich::royal::render(c, v),
        Theme::Kyoko => super::kyoko::render(c, v),
        Theme::KyokoPolishedLight => {
            super::kyoko_polished::render(c, v, &super::kyoko_polished::LIGHT);
        }
        Theme::KyokoPolishedDark => {
            super::kyoko_polished::render(c, v, &super::kyoko_polished::DARK);
        }
        Theme::Sopia => super::sopia::render(c, v),
        Theme::SopiaPastelOrbit => super::sopia_rich::pastel::render(c, v),
        Theme::SopiaDeepSpaceHud => super::sopia_rich::hud::render(c, v),
        Theme::SopiaCyberSciencePop => super::sopia_rich::cyber::render(c, v),
        Theme::Mela => super::mela::render(c, v),
        Theme::MelaAquaMatsuri => super::mela_rich::aqua::render(c, v),
        Theme::MelaHikeshiNight => super::mela_rich::hikeshi::render(c, v),
        Theme::MelaDualToneShrine => super::mela_rich::shrine::render(c, v),
        Theme::Fallback => super::fallback::render(c, v),
    }
}
