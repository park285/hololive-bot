use super::{cases, renderer};
use crate::golden::compare;

const DIR: &str = "src/schedulecard/tests/golden-2560x1440";

fn classic(name: &str) {
    let case = cases::find(name);
    let img = renderer()
        .paint_classic(&cases::card(&case))
        .expect("paint");
    compare(DIR, name, &img);
}

macro_rules! classic_goldens {
    ($($test:ident => $name:literal),* $(,)?) => {
        $(
            #[test]
            fn $test() {
                classic($name);
            }
        )*
    };
}

classic_goldens! {
    fallback_16x9 => "fallback-16x9",
    tsuzuri_16x9 => "tsuzuri-16x9",
    kyoko_16x9 => "kyoko-16x9",
    sopia_16x9 => "sopia-16x9",
    mela_16x9 => "mela-16x9",
    tsuzuri_postage_diary => "tsuzuri-postage-diary",
    tsuzuri_airmail_envelope => "tsuzuri-airmail-envelope",
    tsuzuri_royal_post_uniform => "tsuzuri-royal-post-uniform",
    kyoko_polished_light => "kyoko-polished-light",
    kyoko_polished_dark => "kyoko-polished-dark",
    sopia_pastel_orbit => "sopia-pastel-orbit",
    sopia_deep_space_hud => "sopia-deep-space-hud",
    sopia_cyber_science_pop => "sopia-cyber-science-pop",
    mela_aqua_matsuri => "mela-aqua-matsuri",
    mela_hikeshi_night => "mela-hikeshi-night",
    mela_dual_tone_shrine => "mela-dual-tone-shrine",
    empty_fallback_16x9 => "empty-fallback-16x9",
    empty_mela_hikeshi => "empty-mela-hikeshi",
    overflow_kyoko_16x9 => "overflow-kyoko-16x9",
    overflow_mela_16x9 => "overflow-mela-16x9",
    overflow_tsuzuri_airmail => "overflow-tsuzuri-airmail",
    overflow_sopia_16x9 => "overflow-sopia-16x9",
}
