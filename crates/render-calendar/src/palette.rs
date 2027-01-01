use hololive_render::draw::color::{Rgba, hex};

use super::model::{hsl, hue_weights};
use super::page::Theme;

mod dark;
mod light;
pub mod tokens;
use tokens::pair;
pub use tokens::{Palette, PortraitFrame, SpotTone};

pub fn spot_color(hue: f64, chromatic: bool, fallback: Rgba, tone: SpotTone) -> Rgba {
    if !chromatic {
        return fallback;
    }
    let w = hue_weights(hue);
    match tone {
        SpotTone::CreamCard => hsl(
            w.adjusted,
            0.58 - 0.06 * w.green,
            0.45 - 0.05 * w.yellow - 0.04 * w.green + 0.06 * w.deep,
        ),
        SpotTone::LightPaper => hsl(
            w.adjusted,
            0.64 - 0.06 * w.green,
            0.45 - 0.06 * w.yellow - 0.05 * w.green + 0.06 * w.deep,
        ),
        SpotTone::DarkBoard => hsl(
            w.adjusted,
            0.54 - 0.05 * w.green,
            0.62 - 0.04 * w.yellow - 0.03 * w.green + 0.07 * w.deep,
        ),
    }
}

pub fn palette(theme: Theme, is_bday: bool) -> Palette {
    let set = match theme {
        Theme::CreamBromide => &dark::CREAM_BROMIDE,
        Theme::KurokamiRisograph => &dark::KUROKAMI_RISOGRAPH,
        Theme::HoloStage => &dark::HOLO_STAGE,
        Theme::ShirokamiRisograph => &light::SHIROKAMI_RISOGRAPH,
        Theme::SakuraSoraPress => &light::SAKURA_SORA_PRESS,
        Theme::MuseumArchive | Theme::PrismDaylight => &MUSEUM_ARCHIVE,
    };
    set[usize::from(is_bday)]
}

const MUSEUM_ARCHIVE: [Palette; 2] = [
    museum_archive(0x1658D6, 0x124BB8),
    museum_archive(0xD12445, 0xB81D3A),
];

const fn museum_archive(accent: u32, index_head_fg: u32) -> Palette {
    Palette {
        frame: PortraitFrame::PassePartout,
        board_spot: SpotTone::LightPaper,
        card_spot: SpotTone::LightPaper,
        cream_cards: false,
        flush_roster: true,
        hatch_thickness: 1.8,
        month_tile: None,
        date_tab: Some(pair(accent, 0xFFFFFF)),
        cell_stamp: Some(pair(0xF2C438, 0x191918)),
        active_frame: Some(hex(0x1E1E1C)),
        top_rule: None,
        outer_canvas: hex(0xD8D5CC),
        board_paper: hex(0xF7F5EF),
        board_border: hex(0x1E1E1C),
        obi_primary: hex(accent),
        obi_second: hex(0x1E1E1C),
        num_fg: hex(0x191918),
        num_shadow: hex(accent),
        ink: hex(0x191918),
        sub_ink: hex(0x52514C),
        muted_ink: hex(0x706E67),
        sun_ink: hex(0xC92442),
        sat_ink: hex(0x1658D6),
        dow_bg: hex(0xE5E2D9),
        dow_fg: hex(0x191918),
        dow_sun_fg: hex(0xC92442),
        dow_sat_fg: hex(0x1658D6),
        dow_sun_bar: hex(0xC92442),
        dow_sat_bar: hex(0x1658D6),
        dow_rule: hex(0x1E1E1C),
        hatch_base: hex(0xE7E4DC),
        hatch_stripe: hex(0xD9D5CA),
        quiet_cell_bg: hex(0xEEECE5),
        quiet_num: hex(0x7A7870),
        grid_line: hex(0xCFCBC0),
        strong_line: hex(0x1E1E1C),
        active_head_bg: hex(0x1E1E1C),
        active_head_fg: hex(0x000000),
        active_head_sub: hex(0x000000),
        active_body_bg: hex(0xFFFFFF),
        photo_mat: hex(0xDDD9CE),
        photo_inner_line: hex(0x8C887E),
        active_cap_bg: hex(0xFFFFFF),
        active_cap_ink: hex(0x191918),
        active_cap_sub: hex(0x52514C),
        mast_stamp_bg: hex(accent),
        mast_stamp_fg: hex(0xFFFFFF),
        index_bg: hex(0xF3F1EA),
        index_top_rule: hex(accent),
        index_head_fg: hex(index_head_fg),
        roster_head_bg: hex(0x1E1E1C),
        roster_bar: hex(accent),
        roster_title_fg: hex(0xF7F5EF),
        roster_sub_fg: hex(0xC2BFB6),
        roster_stamp_bg: hex(0xF2C438),
        roster_stamp_fg: hex(0x191918),
    }
}
