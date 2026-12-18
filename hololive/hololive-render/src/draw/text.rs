use std::cell::RefCell;
use std::collections::HashMap;
use std::sync::Arc;

use cache::concurrent::ConcurrentSieveCache;
use cache::sieve::Limits;

use skrifa::instance::{LocationRef, Size};
use skrifa::metrics::GlyphMetrics;
use skrifa::outline::{DrawSettings, OutlinePen};
use skrifa::raw::ReadError;
use skrifa::{FontRef, GlyphId, MetadataProvider, OutlineGlyphCollection, charmap::Charmap};

use super::canvas::{Canvas, OutlineCache};
use super::color::Rgba;
use super::geom::{Affine, Pt, Shape, pt, xf};
use super::image::{AlphaMask, PixelRect};
use super::unicode::{is_dash_punctuation, is_symbol};
use crate::fonts;

#[cfg(test)]
mod tests;

#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum Face {
    Bold,
    XBold,
    Hand,
    Round,
    Impact,
    Sign,
    Fat,
    Regular,
}

const FACES: [Face; 8] = [
    Face::Bold,
    Face::XBold,
    Face::Hand,
    Face::Round,
    Face::Impact,
    Face::Sign,
    Face::Fat,
    Face::Regular,
];

impl Face {
    const fn data(self) -> &'static [u8] {
        match self {
            Self::Bold => fonts::PRETENDARD_BOLD,
            Self::XBold => fonts::PRETENDARD_EXTRA_BOLD,
            Self::Hand => fonts::YEON_SUNG,
            Self::Round => fonts::JUA,
            Self::Impact => fonts::BLACK_HAN_SANS,
            Self::Sign => fonts::DO_HYEON,
            Self::Fat => fonts::BAGEL_FAT_ONE,
            Self::Regular => fonts::PRETENDARD_REGULAR,
        }
    }

    const fn name(self) -> &'static str {
        match self {
            Self::Bold => "Pretendard-Bold",
            Self::XBold => "Pretendard-ExtraBold",
            Self::Hand => "YeonSung-Regular",
            Self::Round => "Jua-Regular",
            Self::Impact => "BlackHanSans-Regular",
            Self::Sign => "DoHyeon-Regular",
            Self::Fat => "BagelFatOne-Regular",
            Self::Regular => "Pretendard-Regular",
        }
    }

    const fn slot(self) -> usize {
        self as usize
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum Fallback {
    ScheduleCard,
    Calendar,
}

impl Fallback {
    const fn slot(self) -> usize {
        self as usize
    }
}

#[derive(Clone, Copy, Debug)]
pub enum Seg {
    Move(Pt),
    Line(Pt),
    Quad(Pt, Pt),
    Cube(Pt, Pt, Pt),
}

#[derive(Debug, Default)]
pub struct Glyph {
    pub segs: Vec<Seg>,
    pub adv: f64,
}

struct Source {
    charmap: Charmap<'static>,
    metrics: GlyphMetrics<'static>,
    outlines: OutlineGlyphCollection<'static>,
    upem: f64,
}

impl Source {
    fn parse(data: &'static [u8]) -> Result<Self, ReadError> {
        let font = FontRef::new(data)?;
        let upem = f64::from(
            font.metrics(Size::unscaled(), LocationRef::default())
                .units_per_em,
        );
        Ok(Self {
            charmap: font.charmap(),
            metrics: font.glyph_metrics(Size::unscaled(), LocationRef::default()),
            outlines: font.outline_glyphs(),
            upem,
        })
    }

    fn lookup(&self, c: char) -> Option<GlyphId> {
        self.charmap.map(c).filter(|g| g.to_u32() != 0)
    }

    fn glyph(&self, gid: GlyphId) -> Glyph {
        let adv = self
            .metrics
            .advance_width(gid)
            .map_or(0.0, |a| f64::from(a) / self.upem);
        let mut pen = Collect {
            upem: self.upem,
            segs: Vec::new(),
        };
        if let Some(outline) = self.outlines.get(gid) {
            let settings = DrawSettings::unhinted(Size::unscaled(), LocationRef::default());
            if outline.draw(settings, &mut pen).is_err() {
                pen.segs.clear();
            }
        }
        Glyph {
            segs: pen.segs,
            adv,
        }
    }
}

struct Collect {
    upem: f64,
    segs: Vec<Seg>,
}

impl Collect {
    fn p(&self, x: f32, y: f32) -> Pt {
        pt(f64::from(x) / self.upem, -f64::from(y) / self.upem)
    }
}

impl OutlinePen for Collect {
    fn move_to(&mut self, x: f32, y: f32) {
        let p = self.p(x, y);
        self.segs.push(Seg::Move(p));
    }

    fn line_to(&mut self, x: f32, y: f32) {
        let p = self.p(x, y);
        self.segs.push(Seg::Line(p));
    }

    fn quad_to(&mut self, cx0: f32, cy0: f32, x: f32, y: f32) {
        let seg = Seg::Quad(self.p(cx0, cy0), self.p(x, y));
        self.segs.push(seg);
    }

    fn curve_to(&mut self, cx0: f32, cy0: f32, cx1: f32, cy1: f32, x: f32, y: f32) {
        let seg = Seg::Cube(self.p(cx0, cy0), self.p(cx1, cy1), self.p(x, y));
        self.segs.push(seg);
    }

    fn close(&mut self) {}
}

const MAX_CACHED_GLYPHS: usize = 4096;

type SharedGlyphCache = ConcurrentSieveCache<(Fallback, Face, char), Arc<Glyph>>;

#[derive(Clone, Eq, PartialEq, Hash)]
struct LabelKey {
    face: Face,
    fallback: Fallback,
    value: Box<str>,
    align: Align,
    position: [u64; 2],
    size: u64,
    tracking: u64,
    scale: u64,
    clip: PixelRect,
}

pub struct FontSet {
    labels: ConcurrentSieveCache<LabelKey, Arc<AlphaMask>>,
    faces: Vec<Source>,
    jp: Source,
    mids: [[f64; 8]; 2],
    cache: SharedGlyphCache,
    outlines: OutlineCache,
}

#[derive(Debug, thiserror::Error)]
#[error("parse embedded font {face}")]
pub struct FontError {
    face: &'static str,
    #[source]
    source: ReadError,
}

fn bold_symbol(c: char) -> bool {
    !c.is_ascii() && (is_symbol(c) || is_dash_punctuation(c) || c == '·')
}

impl FontSet {
    pub fn load() -> Result<Self, FontError> {
        let faces = FACES
            .iter()
            .map(|f| {
                Source::parse(f.data()).map_err(|source| FontError {
                    face: f.name(),
                    source,
                })
            })
            .collect::<Result<Vec<_>, _>>()?;
        let jp = Source::parse(fonts::NOTO_SANS_JP).map_err(|source| FontError {
            face: "NotoSansJP-Regular-subset",
            source,
        })?;
        let mut set = Self {
            faces,
            jp,
            mids: [[0.0; 8]; 2],
            cache: ConcurrentSieveCache::new(Limits::entries(MAX_CACHED_GLYPHS)),
            outlines: OutlineCache::new(),
            labels: ConcurrentSieveCache::new(Limits::with_bytes(384, 6 << 20)),
        };
        for fb in [Fallback::ScheduleCard, Fallback::Calendar] {
            for f in FACES {
                set.mids[fb.slot()][f.slot()] = set.measure_mid(f, fb);
            }
        }
        Ok(set)
    }

    fn cached_glyph(&self, fc: Face, c: char, fb: Fallback) -> Arc<Glyph> {
        self.cache
            .get_or_insert_with((fb, fc, c), || Arc::new(self.resolve(fc, c, fb)))
    }

    fn resolve(&self, fc: Face, c: char, fb: Fallback) -> Glyph {
        match fb {
            Fallback::ScheduleCard => self.resolve_schedule_card(fc, c),
            Fallback::Calendar => self.resolve_calendar(fc, c),
        }
    }

    fn resolve_calendar(&self, fc: Face, c: char) -> Glyph {
        [fc, Face::XBold, Face::Bold]
            .iter()
            .map(|f| &self.faces[f.slot()])
            .chain(std::iter::once(&self.jp))
            .find_map(|src| src.lookup(c).map(|gid| src.glyph(gid)))
            .unwrap_or_default()
    }

    fn resolve_schedule_card(&self, fc: Face, c: char) -> Glyph {
        let src = if fc != Face::XBold && bold_symbol(c) {
            &self.faces[Face::Bold.slot()]
        } else {
            &self.faces[fc.slot()]
        };
        let found = src.lookup(c).map(|g| (src, g)).or_else(|| {
            let bold = &self.faces[Face::Bold.slot()];
            bold.lookup(c)
                .map(|g| (bold, g))
                .or_else(|| self.jp.lookup(c).map(|g| (&self.jp, g)))
        });
        found.map_or_else(Glyph::default, |(src, gid)| src.glyph(gid))
    }

    pub fn covers(&self, c: char) -> bool {
        self.jp.lookup(c).is_some() || self.faces.iter().any(|f| f.lookup(c).is_some())
    }

    fn measure_mid(&self, fc: Face, fb: Fallback) -> f64 {
        let (mut sum, mut n) = (0.0, 0);
        for c in ['0', '한'] {
            let (top, bot) = y_extent(&self.resolve(fc, c, fb));
            if !top.is_infinite() {
                sum -= f64::midpoint(top, bot);
                n += 1;
            }
        }
        if n == 0 { 0.355 } else { sum / f64::from(n) }
    }
}

fn y_extent(g: &Glyph) -> (f64, f64) {
    let (mut top, mut bot) = (f64::INFINITY, f64::NEG_INFINITY);
    for seg in &g.segs {
        let pts: &[Pt] = match seg {
            Seg::Move(p) | Seg::Line(p) => &[*p],
            Seg::Quad(a, b) => &[*a, *b],
            Seg::Cube(a, b, e) => &[*a, *b, *e],
        };
        for p in pts {
            top = top.min(p.y);
            bot = bot.max(p.y);
        }
    }
    (top, bot)
}

#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Txt {
    pub size: f64,
    pub face: Face,
    pub track: f64,
}

pub const fn txt(size: f64, face: Face) -> Txt {
    Txt {
        size,
        face,
        track: 0.0,
    }
}

pub const fn tracked(size: f64, face: Face, track: f64) -> Txt {
    Txt { size, face, track }
}

impl Txt {
    #[must_use]
    pub fn scaled(self, k: f64) -> Self {
        Self {
            size: self.size * k,
            face: self.face,
            track: self.track * k,
        }
    }
}

type LocalGlyphCache = RefCell<HashMap<(Face, char), Arc<Glyph>>>;

pub struct Fonts<'r> {
    set: &'r FontSet,
    fallback: Fallback,
    local: LocalGlyphCache,
}

impl<'r> Fonts<'r> {
    pub(super) const fn outlines(&self) -> &OutlineCache {
        &self.set.outlines
    }

    pub fn new(set: &'r FontSet, fallback: Fallback) -> Self {
        Self {
            set,
            fallback,
            local: RefCell::new(HashMap::new()),
        }
    }

    pub fn covers(&self, c: char) -> bool {
        self.set.covers(c)
    }

    pub fn glyph(&self, fc: Face, c: char) -> Arc<Glyph> {
        if let Some(g) = self.local.borrow().get(&(fc, c)) {
            return Arc::clone(g);
        }
        let g = self.set.cached_glyph(fc, c, self.fallback);
        self.local.borrow_mut().insert((fc, c), Arc::clone(&g));
        g
    }

    pub fn adv(&self, fc: Face, c: char) -> f64 {
        if let Some(glyph) = self.local.borrow().get(&(fc, c)) {
            return glyph.adv;
        }
        self.glyph(fc, c).adv
    }

    pub fn width(&self, t: Txt, s: &str) -> f64 {
        let (mut w, mut n) = (0.0, 0u32);
        for c in s.chars() {
            w += self.adv(t.face, c) * t.size;
            n += 1;
        }
        if n > 1 {
            w += t.track * f64::from(n - 1);
        }
        w
    }

    pub const fn mid(&self, t: Txt) -> f64 {
        self.set.mids[self.fallback.slot()][t.face.slot()] * t.size
    }

    pub fn fit_size(&self, mut t: Txt, s: &str, bounds: (f64, f64)) -> Txt {
        let (max_w, min_size) = bounds;
        while t.size > min_size && self.width(t, s) > max_w {
            t.size -= 1.0;
        }
        t
    }

    fn break_point(&self, t: Txt, line: &str, max_w: f64) -> (usize, usize) {
        let (mut w, mut brk) = (0.0, 0);
        for (n, (i, c)) in line.char_indices().enumerate() {
            if c == ' ' {
                brk = i + 1;
            } else if c == '(' && i > 0 {
                brk = i;
            }
            w += self.adv(t.face, c) * t.size;
            if w + t.track * super::num::float(n) > max_w {
                return (i, brk);
            }
        }
        (line.len(), brk)
    }

    pub fn wrap(&self, t: Txt, s: &str, limits: (f64, usize)) -> (Vec<String>, bool) {
        let (max_w, max_lines) = limits;
        let mut rem = s.trim();
        let mut lines = Vec::new();
        let mut cut = false;
        while lines.len() < max_lines {
            if self.width(t, rem) <= max_w {
                lines.push(rem.to_owned());
                return (lines, cut);
            }
            if lines.len() + 1 == max_lines {
                lines.push(self.ellipsize(t, rem, max_w));
                return (lines, true);
            }
            let (mut end, brk) = self.break_point(t, rem, max_w);
            if end == 0 {
                lines.push(self.ellipsize(t, rem, max_w));
                return (lines, true);
            }
            if brk > 0 && brk <= end {
                end = brk;
            } else if !rem[end..].starts_with(' ') {
                cut = true;
            }
            lines.push(rem[..end].trim().to_owned());
            rem = rem[end..].trim();
        }
        (lines, cut)
    }

    pub fn clamp(&self, t: Txt, s: &str, max_w: f64) -> String {
        if self.width(t, s) <= max_w {
            return s.to_owned();
        }
        self.ellipsize(t, s, max_w)
    }

    fn ellipsize(&self, t: Txt, s: &str, max_w: f64) -> String {
        self.ellipsis_prefix(t, s, max_w)
            .map_or_else(String::new, |prefix| format!("{prefix}…"))
    }

    pub fn ellipsis_prefix<'s>(&self, t: Txt, s: &'s str, max_w: f64) -> Option<&'s str> {
        let ellipsis = self.adv(t.face, '…') * t.size;
        let mut end = None;
        let mut width = 0.0;
        let mut space = false;
        for (n, (i, c)) in s.char_indices().enumerate() {
            if !space && width + ellipsis + t.track * super::num::float(n) <= max_w {
                end = Some(i);
            }
            width += self.adv(t.face, c) * t.size;
            space = c == ' ';
        }
        end.map(|i| &s[..i])
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum Align {
    L,
    C,
    R,
}

#[derive(Clone, Copy, Debug)]
pub struct Label<'s> {
    pub t: Txt,
    pub s: &'s str,
    pub x: f64,
    pub y: f64,
    pub al: Align,
}

impl Label<'_> {
    fn left_x(self, fonts: &Fonts<'_>) -> f64 {
        match self.al {
            Align::L => self.x,
            Align::C => self.x - fonts.width(self.t, self.s) / 2.0,
            Align::R => self.x - fonts.width(self.t, self.s),
        }
    }
}

pub const fn left(t: Txt, s: &str, x: f64, y: f64) -> Label<'_> {
    Label {
        t,
        s,
        x,
        y,
        al: Align::L,
    }
}

pub const fn center(t: Txt, s: &str, x: f64, y: f64) -> Label<'_> {
    Label {
        t,
        s,
        x,
        y,
        al: Align::C,
    }
}

pub const fn right(t: Txt, s: &str, x: f64, y: f64) -> Label<'_> {
    Label {
        t,
        s,
        x,
        y,
        al: Align::R,
    }
}

fn append_glyph(out: &mut Shape, g: &Glyph, origin: Pt, size: f64) {
    let px = |p: Pt| pt(origin.x + p.x * size, origin.y + p.y * size);
    for seg in &g.segs {
        match *seg {
            Seg::Move(p) => {
                if !out.subs.is_empty() {
                    out.close();
                }
                let q = px(p);
                out.move_to(q.x, q.y);
            }
            Seg::Line(p) => {
                let q = px(p);
                out.line_to(q.x, q.y);
            }
            Seg::Quad(c, e) => out.quad_to(px(c), px(e)),
            Seg::Cube(c1, c2, e) => out.cube_to(px(c1), px(c2), px(e)),
        }
    }
}

impl Canvas<'_> {
    pub fn text_shape(&self, l: Label<'_>) -> Shape {
        let f = self.f;
        let mut x = l.left_x(f);
        let mut out = Shape::default();
        for c in l.s.chars() {
            let g = f.glyph(l.t.face, c);
            append_glyph(&mut out, &g, pt(x, l.y), l.t.size);
            x += g.adv * l.t.size + l.t.track;
        }
        if !out.subs.is_empty() {
            out.close();
        }
        out
    }

    pub fn text(&mut self, l: Label<'_>, col: Rgba) {
        #[cfg(any(test, feature = "test-support"))]
        if let Some(drawn) = &mut self.drawn_text {
            let width = self.f.width(l.t, l.s);
            let left = l.left_x(self.f);
            drawn.push(super::canvas::DrawnText {
                value: l.s.to_owned(),
                left,
                right: left + width,
                y: l.y,
            });
        }
        let key = LabelKey {
            face: l.t.face,
            fallback: self.f.fallback,
            value: l.s.into(),
            align: l.al,
            position: [l.x.to_bits(), l.y.to_bits()],
            size: l.t.size.to_bits(),
            tracking: l.t.track.to_bits(),
            scale: self.s.to_bits(),
            clip: self.img.rect,
        };
        let alpha = self.f.set.labels.get_or_insert_weighted(
            key,
            |a| size_of::<LabelKey>() + l.s.len() + size_of::<AlphaMask>() + a.pixels.capacity(),
            || Arc::new(self.text_mask(&self.text_shape(l))),
        );
        self.stamp(&alpha, (0.0, 0.0), col);
    }

    pub fn transformed_text(&mut self, l: Label<'_>, transform: Affine, col: Rgba) {
        let shape = xf(&self.text_shape(l), transform);
        let alpha = self.text_mask(&shape);
        self.stamp(&alpha, (0.0, 0.0), col);
    }

    pub fn text_mid(&mut self, l: Label<'_>, col: Rgba) {
        let y = l.y + self.f.mid(l.t);
        self.text(Label { y, ..l }, col);
    }

    pub fn text_mid_shape(&self, t: Txt, s: &str) -> Shape {
        self.text_shape(center(t, s, 0.0, self.f.mid(t)))
    }
}
