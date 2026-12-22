use super::num::byte;

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct Rgba {
    pub r: u8,
    pub g: u8,
    pub b: u8,
    pub a: u8,
}

#[derive(Clone, Copy)]
pub struct PremulRgba16([u32; 4]);

impl PremulRgba16 {
    pub fn from_pixel(pixel: [u8; 4]) -> Self {
        Self(pixel.map(|v| u32::from(v) * 257))
    }

    pub const fn channels(self) -> [u32; 4] {
        self.0
    }
}

impl Rgba {
    pub const fn channels(self) -> [u8; 4] {
        [self.r, self.g, self.b, self.a]
    }

    pub fn wide(self) -> PremulRgba16 {
        PremulRgba16::from_pixel(self.channels())
    }

    pub const fn rgb24(self) -> u32 {
        (self.r as u32) << 16 | (self.g as u32) << 8 | self.b as u32
    }
}

pub const fn hex(v: u32) -> Rgba {
    let [_, r, g, b] = v.to_be_bytes();
    Rgba { r, g, b, a: 255 }
}

pub fn rgba(v: u32, a: f64) -> Rgba {
    let a = a.clamp(0.0, 1.0);
    let c = hex(v);
    let scale = |x: u8| byte(f64::from(x) * a + 0.5);
    Rgba {
        r: scale(c.r),
        g: scale(c.g),
        b: scale(c.b),
        a: byte(255.0 * a + 0.5),
    }
}

pub fn mix(a: Rgba, b: Rgba, t: f64) -> Rgba {
    let t = t.clamp(0.0, 1.0);
    let l = |x: u8, y: u8| byte(f64::from(x) * (1.0 - t) + f64::from(y) * t + 0.5);
    Rgba {
        r: l(a.r, b.r),
        g: l(a.g, b.g),
        b: l(a.b, b.b),
        a: l(a.a, b.a),
    }
}

pub fn hsl(h: f64, s: f64, l: f64) -> Rgba {
    let c = (1.0 - (2.0 * l - 1.0).abs()) * s;
    let x = c * (1.0 - ((h / 60.0) % 2.0 - 1.0).abs());
    let m = l - c / 2.0;
    let (r, g, b) = if h < 60.0 {
        (c, x, 0.0)
    } else if h < 120.0 {
        (x, c, 0.0)
    } else if h < 180.0 {
        (0.0, c, x)
    } else if h < 240.0 {
        (0.0, x, c)
    } else if h < 300.0 {
        (x, 0.0, c)
    } else {
        (c, 0.0, x)
    };
    Rgba {
        r: byte((r + m) * 255.0 + 0.5),
        g: byte((g + m) * 255.0 + 0.5),
        b: byte((b + m) * 255.0 + 0.5),
        a: 255,
    }
}

#[expect(
    clippy::float_cmp,
    reason = "the maximum is one of the three channels, so equality picks that channel exactly"
)]
pub fn rgb_to_hsv(r: f64, g: f64, b: f64) -> (f64, f64, f64) {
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

pub const fn normalize_blend(sum: u16) -> u8 {
    let wide = sum + (sum >> 8);
    (wide + 1 + (wide >> 8)).to_le_bytes()[1]
}
