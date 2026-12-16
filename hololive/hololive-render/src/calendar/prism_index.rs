use super::prism::{Prism, WIDTH};
use crate::draw::canvas::{Canvas, Drop};
use crate::draw::geom::Rect;
use crate::draw::text::{Face, center, txt};
pub fn empty_banner(c: &mut Canvas<'_>, px: &Prism<'_, '_>) {
    let (lay, th, text) = (px.lay, px.th, px.spec.empty);
    if text.is_empty() {
        return;
    }
    let cy = lay.grid_top() + lay.grid_h() / 2.0;
    let (bw, bh) = (460.0, 84.0);
    let bb = Rect::new(WIDTH / 2.0 - bw / 2.0, cy - bh / 2.0, bw, bh);
    let sh = bb.rrect(20.0);
    c.shadow(
        &sh,
        Drop {
            dx: 0.0,
            dy: 6.0,
            blur: 16.0,
            col: th.card_shadow,
        },
    );
    c.fill(&sh, th.index_fill);
    c.stroke(&sh, 1.6, th.index_border);
    c.text_mid(
        center(txt(18.0, Face::XBold), text, bb.cx(), bb.cy()),
        th.ink,
    );
}
