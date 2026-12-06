use super::{cases, renderer};
use crate::golden::compare;

const DIR: &str = "src/schedulecard/tests/golden";

fn classic(name: &str) {
    let case = cases::find(name);
    let img = renderer()
        .paint_classic(&cases::card(&case), case.format)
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
    fallback_4x3 => "fallback-4x3",
    fallback_3x4 => "fallback-3x4",
    tsuzuri_16x9 => "tsuzuri-16x9",
    tsuzuri_4x3 => "tsuzuri-4x3",
    tsuzuri_3x4 => "tsuzuri-3x4",
    kyoko_16x9 => "kyoko-16x9",
    kyoko_4x3 => "kyoko-4x3",
    kyoko_3x4 => "kyoko-3x4",
    sopia_4x3 => "sopia-4x3",
    sopia_3x4 => "sopia-3x4",
    mela_16x9 => "mela-16x9",
    mela_4x3 => "mela-4x3",
    mela_3x4 => "mela-3x4",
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
    overflow_kyoko_4x3 => "overflow-kyoko-4x3",
    overflow_tsuzuri_airmail => "overflow-tsuzuri-airmail",
    overflow_sopia_16x9 => "overflow-sopia-16x9",
    overflow_mela_3x4 => "overflow-mela-3x4",
}

#[test]
fn orbit_busy_pages() {
    let case = cases::find("orbit-busy");
    let pages = renderer()
        .paint_orbit(&cases::card(&case), case.format)
        .expect("paint");
    assert_eq!(pages.len(), 2);
    for (i, page) in pages.iter().enumerate() {
        compare(DIR, &format!("orbit-busy-p{}", i + 1), page);
    }
}
