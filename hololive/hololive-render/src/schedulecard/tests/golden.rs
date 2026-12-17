use super::{cases, renderer};
use crate::golden::compare;

const DIR: &str = "src/schedulecard/tests/golden-2880x3840";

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
    fallback_3x4 => "fallback-3x4",
    tsuzuri_3x4 => "tsuzuri-3x4",
    kyoko_3x4 => "kyoko-3x4",
    sopia_3x4 => "sopia-3x4",
    mela_3x4 => "mela-3x4",
    koyori_3x4 => "koyori-3x4",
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
    koyori_asakoyo_morning => "koyori-asakoyo-morning",
    koyori_editorial_pink => "koyori-editorial-pink",
    koyori_dream_spark => "koyori-dream-spark",
    koyori_labcoat_editorial => "koyori-labcoat-editorial",
    koyori_lab_chalkboard => "koyori-lab-chalkboard",
    empty_fallback_3x4 => "empty-fallback-3x4",
    empty_mela_hikeshi => "empty-mela-hikeshi",
    empty_koyori_chalkboard => "empty-koyori-chalkboard",
    overflow_kyoko_3x4 => "overflow-kyoko-3x4",
    overflow_mela_3x4 => "overflow-mela-3x4",
    overflow_tsuzuri_airmail => "overflow-tsuzuri-airmail",
    overflow_sopia_3x4 => "overflow-sopia-3x4",
    overflow_koyori_editorial => "overflow-koyori-editorial",
}
