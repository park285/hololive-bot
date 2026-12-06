use super::num::{index, int};

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct IRect {
    pub x0: i32,
    pub y0: i32,
    pub x1: i32,
    pub y1: i32,
}

impl IRect {
    pub fn points(self) -> impl Iterator<Item = (i32, i32)> {
        (self.y0..self.y1).flat_map(move |y| (self.x0..self.x1).map(move |x| (x, y)))
    }

    pub const fn new(x0: i32, y0: i32, x1: i32, y1: i32) -> Self {
        Self { x0, y0, x1, y1 }
    }

    pub const fn canon(x0: i32, y0: i32, x1: i32, y1: i32) -> Self {
        let (x0, x1) = if x0 > x1 { (x1, x0) } else { (x0, x1) };
        let (y0, y1) = if y0 > y1 { (y1, y0) } else { (y0, y1) };
        Self { x0, y0, x1, y1 }
    }

    pub const fn dx(self) -> i32 {
        self.x1 - self.x0
    }

    pub const fn dy(self) -> i32 {
        self.y1 - self.y0
    }

    pub const fn empty(self) -> bool {
        self.x0 >= self.x1 || self.y0 >= self.y1
    }

    pub fn intersect(self, o: Self) -> Self {
        let r = Self::new(
            self.x0.max(o.x0),
            self.y0.max(o.y0),
            self.x1.min(o.x1),
            self.y1.min(o.y1),
        );
        if r.empty() { Self::default() } else { r }
    }

    pub const fn contains(self, x: i32, y: i32) -> bool {
        self.x0 <= x && x < self.x1 && self.y0 <= y && y < self.y1
    }
}

#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct Image {
    pub rect: IRect,
    pub pix: Vec<u8>,
}

impl Image {
    pub fn new(rect: IRect) -> Self {
        if rect.empty() {
            return Self {
                rect,
                pix: Vec::new(),
            };
        }
        let len = rect
            .x1
            .checked_sub(rect.x0)
            .and_then(|w| usize::try_from(w).ok())
            .and_then(|w| {
                rect.y1
                    .checked_sub(rect.y0)
                    .and_then(|h| usize::try_from(h).ok())
                    .and_then(|h| w.checked_mul(h))
            })
            .and_then(|px| px.checked_mul(4))
            .expect("image dimensions overflow buffer length");
        Self {
            rect,
            pix: vec![0; len],
        }
    }

    pub fn sized(w: usize, h: usize) -> Self {
        Self::new(IRect::new(0, 0, int(w), int(h)))
    }

    pub const fn stride(&self) -> usize {
        index(self.rect.dx()) * 4
    }

    pub const fn offset(&self, x: i32, y: i32) -> usize {
        index(y - self.rect.y0) * self.stride() + index(x - self.rect.x0) * 4
    }

    pub const fn width(&self) -> usize {
        index(self.rect.dx())
    }

    pub const fn height(&self) -> usize {
        index(self.rect.dy())
    }
}

#[derive(Clone, Debug, Default)]
pub struct Alpha {
    pub rect: IRect,
    pub pix: Vec<u8>,
}

impl Alpha {
    pub const fn stride(&self) -> usize {
        index(self.rect.dx())
    }

    pub const fn offset(&self, x: i32, y: i32) -> usize {
        index(y - self.rect.y0) * self.stride() + index(x - self.rect.x0)
    }
}

const M: u64 = 0xffff;

const fn low8(v: u64) -> u8 {
    v.to_le_bytes()[0]
}

pub fn over(d: &mut [u8], s: [u32; 4], ma: u32) {
    let ma = u64::from(ma);
    let a = (M - u64::from(s[3]) * ma / M) * 0x101;
    for (i, c) in d.iter_mut().take(4).enumerate() {
        *c = low8(((u64::from(*c) * a + u64::from(s[i]) * ma) / M) >> 8);
    }
}

pub fn over_full(d: &mut [u8], s: [u32; 4]) {
    let a = (M - u64::from(s[3])) * 0x101;
    for (i, c) in d.iter_mut().take(4).enumerate() {
        *c = low8((u64::from(*c) * a / M + u64::from(s[i])) >> 8);
    }
}

impl Image {
    pub fn draw_uniform(&mut self, r: IRect, src: [u32; 4], mask: &Alpha) {
        for (x, y) in r.points() {
            let ma = u32::from(mask.pix[mask.offset(x, y)]);
            if ma == 0 {
                continue;
            }
            let o = self.offset(x, y);
            over(&mut self.pix[o..o + 4], src, ma * 0x101);
        }
    }

    pub fn draw_image(&mut self, r: IRect, src: &Self, mask: &Alpha) {
        for y in r.y0..r.y1 {
            for x in r.x0..r.x1 {
                let ma = u32::from(mask.pix[mask.offset(x, y)]) * 0x101;
                let so = src.offset(x, y);
                let s = [
                    u32::from(src.pix[so]) * 0x101,
                    u32::from(src.pix[so + 1]) * 0x101,
                    u32::from(src.pix[so + 2]) * 0x101,
                    u32::from(src.pix[so + 3]) * 0x101,
                ];
                let o = self.offset(x, y);
                over(&mut self.pix[o..o + 4], s, ma);
            }
        }
    }

    pub fn fill_over(&mut self, r: IRect, src: [u32; 4]) {
        let r = r.intersect(self.rect);
        for y in r.y0..r.y1 {
            for x in r.x0..r.x1 {
                let o = self.offset(x, y);
                over_full(&mut self.pix[o..o + 4], src);
            }
        }
    }
}
