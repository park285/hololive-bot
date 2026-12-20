use std::collections::BTreeMap;

use hololive_render::draw::color::{Rgba, hex, mix};
use hololive_render::{Photo, Premultiplied16};
use time::{Date, Duration, Month};

use super::{DEFAULT_EMPTY_TEXT, DEFAULT_UNKNOWN_NAME, Entry, Page, PageKind};

pub struct Celebrant<'p> {
    pub day: i32,
    pub short_name: String,
    pub full_name: String,
    pub unit: String,
    pub ordinal: i32,
    pub photo: Option<&'p Photo>,
    pub hue: f64,
    pub chromatic: bool,
}

pub struct Spec<'p> {
    pub year: i32,
    pub month: Month,
    pub is_bday: bool,
    pub entries: Vec<Celebrant<'p>>,
    pub empty: &'p str,
}

fn first_non_empty<'a>(candidates: &[&'a str]) -> &'a str {
    candidates
        .iter()
        .copied()
        .find(|s| !s.is_empty())
        .unwrap_or("")
}

fn celebrant<'p>(e: &'p Entry, unknown: &str) -> Celebrant<'p> {
    let mut c = Celebrant {
        day: e.day,
        short_name: unknown.to_owned(),
        full_name: unknown.to_owned(),
        unit: String::new(),
        ordinal: e.ordinal,
        photo: None,
        hue: 0.0,
        chromatic: false,
    };
    let Some(m) = &e.member else {
        return c;
    };
    first_non_empty(&[
        m.short_korean_name.as_str(),
        m.name_ko.as_str(),
        m.name.as_str(),
        unknown,
    ])
    .clone_into(&mut c.short_name);
    first_non_empty(&[
        m.name_ko.as_str(),
        m.short_korean_name.as_str(),
        m.name.as_str(),
        unknown,
    ])
    .clone_into(&mut c.full_name);
    c.unit = m.unit.clone().unwrap_or_default();
    if let Some(photo) = m.photo.as_deref() {
        c.photo = Some(photo);
        (c.hue, c.chromatic) = dominant_hue(photo);
    }
    c
}

impl<'p> Spec<'p> {
    pub fn new(page: &'p Page) -> Self {
        let unknown = first_non_empty(&[page.unknown_name.as_str(), DEFAULT_UNKNOWN_NAME]);
        Self {
            year: page.year,
            month: page.month,
            is_bday: page.kind == PageKind::Birthday,
            entries: page.entries.iter().map(|e| celebrant(e, unknown)).collect(),
            empty: first_non_empty(&[page.empty_text.as_str(), DEFAULT_EMPTY_TEXT]),
        }
    }

    pub fn month_number(&self) -> i32 {
        i32::from(u8::from(self.month))
    }
}

pub fn group_by_day<'p>(entries: &'p [Celebrant<'p>]) -> BTreeMap<i32, Vec<&'p Celebrant<'p>>> {
    let mut by_day: BTreeMap<i32, Vec<&Celebrant<'_>>> = BTreeMap::new();
    for e in entries.iter().filter(|e| (1..=31).contains(&e.day)) {
        by_day.entry(e.day).or_default().push(e);
    }
    by_day
}

pub fn first_of_month(year: i32, month: Month) -> Date {
    Date::from_calendar_date(year, month, 1).unwrap_or(Date::MIN)
}

pub fn days_in_month(year: i32, month: Month) -> i32 {
    i32::from(month.length(year))
}

pub fn first_weekday(year: i32, month: Month) -> i32 {
    i32::from(
        first_of_month(year, month)
            .weekday()
            .number_days_from_sunday(),
    )
}

pub fn dow_ko(year: i32, month: Month, day: i32) -> &'static str {
    const KO: [&str; 7] = ["일", "월", "화", "수", "목", "금", "토"];
    let date = first_of_month(year, month)
        .checked_add(Duration::days(i64::from(day) - 1))
        .unwrap_or(Date::MIN);
    KO[usize::from(date.weekday().number_days_from_sunday())]
}

pub fn shared_group_info(list: &[&Celebrant<'_>]) -> (String, i32) {
    let Some(first) = list.first() else {
        return (String::new(), 0);
    };
    let mut unit = first.unit.as_str();
    let mut ordinal = first.ordinal;
    for item in &list[1..] {
        if item.unit != unit {
            unit = "";
        }
        if item.ordinal != ordinal {
            ordinal = 0;
        }
    }
    (unit.to_owned(), ordinal)
}

pub fn initial(name: &str) -> String {
    name.chars()
        .next()
        .map_or_else(|| "?".to_owned(), |c| c.to_string())
}

pub fn col_alpha(c: Rgba, a: f64) -> Rgba {
    hololive_render::draw::color::rgba(c.rgb24(), a)
}

#[expect(
    clippy::float_cmp,
    reason = "the maximum is one of the three channels, so equality picks that channel exactly"
)]
fn rgb_to_hsv(r: f64, g: f64, b: f64) -> (f64, f64, f64) {
    let mx = r.max(g).max(b);
    let mn = r.min(g).min(b);
    if mx == 0.0 || mx == mn {
        return (0.0, 0.0, mx);
    }
    let d = mx - mn;
    let mut h = if mx == r {
        ((g - b) / d) % 6.0
    } else if mx == g {
        (b - r) / d + 2.0
    } else {
        (r - g) / d + 4.0
    };
    h *= 60.0;
    if h < 0.0 {
        h += 360.0;
    }
    (h, d / mx, mx)
}

pub fn hsl(h: f64, s: f64, l: f64) -> Rgba {
    let mut h = h % 360.0;
    if h < 0.0 {
        h += 360.0;
    }
    hololive_render::draw::color::hsl(h, s.clamp(0.0, 1.0), l.clamp(0.0, 1.0))
}

fn sample_hue(px: Premultiplied16, rad: f64) -> Option<(f64, f64)> {
    if px.a < 16384 {
        return None;
    }
    let ch = |v: u16| f64::from(v) / 65535.0;
    let (h, s, v) = rgb_to_hsv(ch(px.r), ch(px.g), ch(px.b));
    if s < 0.24 || v < 0.22 {
        return None;
    }
    let mut w = s * v;
    if rad < 0.42 && (h <= 44.0 || h >= 345.0) {
        w *= 0.16;
    } else if h > 10.0 && h < 45.0 && s < 0.56 {
        w *= 0.24;
    }
    Some((h, w))
}

#[expect(
    clippy::cast_possible_truncation,
    clippy::cast_sign_loss,
    reason = "hue is already in [0, 360), so h / 10 truncates to a bucket index below 36"
)]
const fn bucket(h: f64) -> usize {
    (h / 10.0) as usize % 36
}

fn hue_histogram(photo: &Photo) -> ([f64; 36], f64, f64) {
    let (w, h) = photo.size();
    let (w_span, h_span) = (f64::from(w.max(1)), f64::from(h.max(1)));
    let (cx, cy) = (w_span / 2.0, h_span / 2.0);
    let step = usize::try_from((w / 96).max(h / 96).max(1)).unwrap_or(1);
    let (mut hist, mut samples, mut total) = ([0.0; 36], 0.0, 0.0);
    for y in (0..h).step_by(step) {
        for x in (0..w).step_by(step) {
            samples += 1.0;
            let rad = ((f64::from(x) - cx) / w_span).hypot((f64::from(y) - cy) / h_span);
            if let Some((hue, weight)) = sample_hue(photo.premultiplied16(x, y), rad) {
                hist[bucket(hue)] += weight;
                total += weight;
            }
        }
    }
    (hist, samples, total)
}

pub fn dominant_hue(photo: &Photo) -> (f64, bool) {
    let (hist, samples, total) = hue_histogram(photo);
    if samples == 0.0 || total / samples < 0.032 {
        return (214.0, false);
    }
    let pair = |i: usize| hist[i] + hist[(i + 1) % 36];
    let mut best = 0;
    for i in 0..36 {
        if pair(i) > pair(best) {
            best = i;
        }
    }
    if hist[best] <= 0.0 {
        return (214.0, false);
    }
    (hololive_render::draw::num::float(best) * 10.0 + 10.0, true)
}

pub fn hue_dist(a: f64, b: f64) -> f64 {
    let d = (a - b).abs() % 360.0;
    if d > 180.0 { 360.0 - d } else { d }
}

pub struct HueWeights {
    pub yellow: f64,
    pub green: f64,
    pub deep: f64,
    pub adjusted: f64,
}

pub fn hue_weights(hue: f64) -> HueWeights {
    let yellow = (-(hue_dist(hue, 64.0) / 26.0).powi(2)).exp();
    let green = (-(hue_dist(hue, 128.0) / 34.0).powi(2)).exp();
    let deep = (-(hue_dist(hue, 248.0) / 34.0).powi(2)).exp();
    HueWeights {
        yellow,
        green,
        deep,
        adjusted: (hue - 10.0 * yellow + 360.0) % 360.0,
    }
}

pub struct MemberColors {
    pub bar: Rgba,
    pub border: Rgba,
    pub aura: Rgba,
}

pub fn member_palette(hue: f64, chromatic: bool, fallback: (Rgba, Rgba, Rgba)) -> MemberColors {
    if !chromatic {
        let (accent, card_border, accent_soft) = fallback;
        return MemberColors {
            bar: accent,
            border: card_border,
            aura: accent_soft,
        };
    }
    let w = hue_weights(hue);
    MemberColors {
        bar: hsl(
            w.adjusted,
            0.72 - 0.08 * w.green,
            0.50 - 0.06 * w.yellow - 0.05 * w.green + 0.07 * w.deep,
        ),
        border: hsl(
            w.adjusted,
            0.54 - 0.06 * w.green,
            0.68 - 0.04 * w.yellow + 0.04 * w.deep,
        ),
        aura: mix(
            hsl(w.adjusted, 0.58 - 0.12 * w.yellow, 0.95),
            hex(0xFFFFFF),
            0.22,
        ),
    }
}
