use super::gfx::clamp;
use super::model::{Celebrant, Spec, dow_ko};
use super::prism::ByDay;
use super::{poster_cells, prism_grid};
use crate::draw::canvas::Canvas;
use crate::draw::color::Rgba;
use crate::draw::geom::{Rect, rect};
use crate::draw::num::float;
use crate::draw::text::{Face, left, right, txt};

pub struct Sidebar {
    pub paper: Rgba,
    pub rule: Rgba,
    pub ink: Rgba,
    pub sub: Rgba,
    pub accent: Rgba,
    pub round: bool,
}

impl Sidebar {
    fn header(&self, c: &mut Canvas<'_>, spec: &Spec<'_>, b: Rect) {
        let shape = b.rrect(if self.round { 18.0 } else { 0.0 });
        c.fill(&shape, self.paper);
        c.stroke(&shape, 1.4, self.rule);
        let title = if spec.is_bday {
            "이달의 생일"
        } else {
            "이달의 데뷔 기념일"
        };
        let top = b.y + 29.0;
        c.text_mid(
            left(txt(21.0, Face::XBold), title, b.x + 20.0, top),
            self.ink,
        );
        let count = format!("{}명", spec.entries.len());
        c.text_mid(
            right(txt(16.0, Face::XBold), &count, b.right() - 18.0, top),
            self.sub,
        );
        c.fill(&rect(b.x + 20.0, b.y + 54.0, b.w - 40.0, 1.5), self.rule);
        c.fill(&rect(b.x + 20.0, b.y + 53.0, 58.0, 3.5), self.accent);
    }

    fn portrait(&self, c: &mut Canvas<'_>, e: &Celebrant<'_>, at: (f64, f64, f64)) {
        let (cx, cy, radius) = at;
        if self.round {
            prism_grid::hero_portrait(
                c,
                prism_grid::Disc {
                    cx,
                    cy,
                    r: radius - 2.5,
                },
                e,
                self.accent,
            );
        } else {
            poster_cells::portrait(
                c,
                Rect::new(cx - radius, cy - radius, 2.0 * radius, 2.0 * radius),
                e,
                (self.accent, -0.07),
            );
        }
    }

    pub fn draw(&self, c: &mut Canvas<'_>, data: (&Spec<'_>, &ByDay<'_, '_>), b: Rect) {
        let (spec, by_day) = data;
        self.header(c, spec, b);
        let count = by_day.values().map(Vec::len).sum::<usize>();
        let people = by_day.values().flatten().copied();
        let slots = count.clamp(1, 26);
        let step = (b.h - 76.0) / float(slots);
        let radius = (step * 0.36).min(28.0);
        let first = b.y + 65.0 + step / 2.0;
        for (i, e) in people.take(slots).enumerate() {
            let cy = first + float(i) * step;
            if i > 0 {
                c.fill(
                    &rect(b.x + 20.0, cy - step / 2.0, b.w - 40.0, 1.0),
                    self.rule,
                );
            }
            if i + 1 == slots && count > slots {
                let more = format!("외 {}명", count - i);
                c.text_mid(left(txt(16.0, Face::Bold), &more, b.x + 20.0, cy), self.sub);
                break;
            }
            let dow = dow_ko(spec.year, spec.month, e.day);
            let day = format!("{:02} {dow}", e.day);
            let t = txt((step * 0.56).min(18.0), Face::XBold);
            c.text_mid(left(t, &day, b.x + 19.0, cy), self.sub);
            let cx = b.x + 78.0 + radius;
            self.portrait(c, e, (cx, cy, radius));
            let mt = txt((step * 0.51).min(15.0), Face::Bold);
            let meta = if spec.is_bday {
                clamp(c.f, mt, &e.unit, 90.0)
            } else {
                clamp(c.f, mt, &format!("{}주년", e.ordinal), 90.0)
            };
            let end = b.right() - 19.0;
            c.text_mid(right(mt, &meta, end, cy), self.sub);
            let x = cx + radius + 13.0;
            let limit = end - c.f.width(mt, &meta) - 12.0 - x;
            let name = clamp(c.f, t, &e.full_name, limit);
            c.text_mid(left(t, &name, x, cy), self.ink);
        }
    }
}
