use hololive_render::draw::color::{Rgba, hex};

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

pub(super) const fn pair(bg: u32, fg: u32) -> Pair {
    Pair {
        bg: hex(bg),
        fg: hex(fg),
    }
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
