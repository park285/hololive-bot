use hololive_render::draw::color::{Rgba, hex};

use super::Theme;
use super::model::{hsl, hue_weights};

mod dark;
mod light;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum PortraitFrame {
    PassePartout,
    BromideMat,
    FullBleed,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum SpotTone {
    DarkBoard,
    CreamCard,
    LightPaper,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Pair {
    pub bg: Rgba,
    pub fg: Rgba,
}

#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Palette {
    pub frame: PortraitFrame,
    pub board_spot: SpotTone,
    pub card_spot: SpotTone,
    pub cream_cards: bool,
    pub flush_roster: bool,
    pub hatch_thickness: f64,
    pub month_tile: Option<Rgba>,
    pub date_tab: Option<Pair>,
    pub cell_stamp: Option<Pair>,
    pub active_frame: Option<Rgba>,
    pub top_rule: Option<Rgba>,
    pub outer_canvas: Rgba,
    pub board_paper: Rgba,
    pub board_border: Rgba,
    pub obi_primary: Rgba,
    pub obi_second: Rgba,
    pub num_fg: Rgba,
    pub num_shadow: Rgba,
    pub ink: Rgba,
    pub sub_ink: Rgba,
    pub muted_ink: Rgba,
    pub sun_ink: Rgba,
    pub sat_ink: Rgba,
    pub dow_bg: Rgba,
    pub dow_fg: Rgba,
    pub dow_sun_fg: Rgba,
    pub dow_sat_fg: Rgba,
    pub dow_sun_bar: Rgba,
    pub dow_sat_bar: Rgba,
    pub dow_rule: Rgba,
    pub hatch_base: Rgba,
    pub hatch_stripe: Rgba,
    pub quiet_cell_bg: Rgba,
    pub quiet_num: Rgba,
    pub grid_line: Rgba,
    pub strong_line: Rgba,
    pub active_head_bg: Rgba,
    pub active_head_fg: Rgba,
    pub active_head_sub: Rgba,
    pub active_body_bg: Rgba,
    pub photo_mat: Rgba,
    pub photo_inner_line: Rgba,
    pub active_cap_bg: Rgba,
    pub active_cap_ink: Rgba,
    pub active_cap_sub: Rgba,
    pub mast_stamp_bg: Rgba,
    pub mast_stamp_fg: Rgba,
    pub index_bg: Rgba,
    pub index_top_rule: Rgba,
    pub index_head_fg: Rgba,
    pub roster_head_bg: Rgba,
    pub roster_bar: Rgba,
    pub roster_title_fg: Rgba,
    pub roster_sub_fg: Rgba,
    pub roster_stamp_bg: Rgba,
    pub roster_stamp_fg: Rgba,
}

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
    Palette {
        frame: PortraitFrame::PassePartout,
        board_spot: SpotTone::LightPaper,
        card_spot: SpotTone::LightPaper,
        cream_cards: false,
        flush_roster: true,
        hatch_thickness: 1.8,
        month_tile: None,
        date_tab: Some(Pair {
            bg: hex(0x1658D6),
            fg: hex(0xFFFFFF),
        }),
        cell_stamp: Some(Pair {
            bg: hex(0xF2C438),
            fg: hex(0x191918),
        }),
        active_frame: Some(hex(0x1E1E1C)),
        top_rule: None,
        outer_canvas: hex(0xD8D5CC),
        board_paper: hex(0xF7F5EF),
        board_border: hex(0x1E1E1C),
        obi_primary: hex(0x1658D6),
        obi_second: hex(0x1E1E1C),
        num_fg: hex(0x191918),
        num_shadow: hex(0x1658D6),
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
        mast_stamp_bg: hex(0x1658D6),
        mast_stamp_fg: hex(0xFFFFFF),
        index_bg: hex(0xF3F1EA),
        index_top_rule: hex(0x1658D6),
        index_head_fg: hex(0x124BB8),
        roster_head_bg: hex(0x1E1E1C),
        roster_bar: hex(0x1658D6),
        roster_title_fg: hex(0xF7F5EF),
        roster_sub_fg: hex(0xC2BFB6),
        roster_stamp_bg: hex(0xF2C438),
        roster_stamp_fg: hex(0x191918),
    },
    Palette {
        frame: PortraitFrame::PassePartout,
        board_spot: SpotTone::LightPaper,
        card_spot: SpotTone::LightPaper,
        cream_cards: false,
        flush_roster: true,
        hatch_thickness: 1.8,
        month_tile: None,
        date_tab: Some(Pair {
            bg: hex(0xD12445),
            fg: hex(0xFFFFFF),
        }),
        cell_stamp: Some(Pair {
            bg: hex(0xF2C438),
            fg: hex(0x191918),
        }),
        active_frame: Some(hex(0x1E1E1C)),
        top_rule: None,
        outer_canvas: hex(0xD8D5CC),
        board_paper: hex(0xF7F5EF),
        board_border: hex(0x1E1E1C),
        obi_primary: hex(0xD12445),
        obi_second: hex(0x1E1E1C),
        num_fg: hex(0x191918),
        num_shadow: hex(0xD12445),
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
        mast_stamp_bg: hex(0xD12445),
        mast_stamp_fg: hex(0xFFFFFF),
        index_bg: hex(0xF3F1EA),
        index_top_rule: hex(0xD12445),
        index_head_fg: hex(0xB81D3A),
        roster_head_bg: hex(0x1E1E1C),
        roster_bar: hex(0xD12445),
        roster_title_fg: hex(0xF7F5EF),
        roster_sub_fg: hex(0xC2BFB6),
        roster_stamp_bg: hex(0xF2C438),
        roster_stamp_fg: hex(0x191918),
    },
];
