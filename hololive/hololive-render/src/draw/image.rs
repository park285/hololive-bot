use super::num::{index, int};

mod backdrop;
pub use backdrop::Backdrop;

#[cfg(test)]
mod tests;

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Hash)]
pub struct IRect {
    pub x0: i32,
    pub y0: i32,
    pub x1: i32,
    pub y1: i32,
}

impl IRect {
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

    pub const fn offset_by(self, dx: i32, dy: i32) -> Self {
        Self::new(self.x0 + dx, self.y0 + dy, self.x1 + dx, self.y1 + dy)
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
        let len = buffer_len(rect);
        Self {
            rect,
            pix: vec![0; len],
        }
    }

    pub fn with_buffer(rect: IRect, mut pix: Vec<u8>) -> Self {
        if rect.empty() {
            pix.clear();
            return Self { rect, pix };
        }
        let len = buffer_len(rect);
        pix.resize(len, 0);
        pix.fill(0);
        Self { rect, pix }
    }

    pub fn into_buffer(self) -> Vec<u8> {
        self.pix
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

fn buffer_len(rect: IRect) -> usize {
    rect.x1
        .checked_sub(rect.x0)
        .and_then(|w| usize::try_from(w).ok())
        .and_then(|w| {
            rect.y1
                .checked_sub(rect.y0)
                .and_then(|h| usize::try_from(h).ok())
                .and_then(|h| w.checked_mul(h))
        })
        .and_then(|px| px.checked_mul(4))
        .expect("image dimensions overflow buffer length")
}

#[derive(Clone, Debug, Default)]
pub struct Alpha {
    pub rect: IRect,
    pub pix: Vec<u8>,
}

impl Alpha {
    pub fn as_ref(&self) -> AlphaRef<'_> {
        AlphaRef {
            rect: self.rect,
            pix: &self.pix,
        }
    }
}

#[derive(Clone, Copy)]
pub struct AlphaRef<'a> {
    pub rect: IRect,
    pub pix: &'a [u8],
}

impl AlphaRef<'_> {
    pub const fn stride(self) -> usize {
        index(self.rect.dx())
    }

    pub const fn offset(self, x: i32, y: i32) -> usize {
        index(y - self.rect.y0) * self.stride() + index(x - self.rect.x0)
    }
}

fn over_px(d: &mut [u8; 4], s: [u32; 4], coverage: u8) {
    let ma = u32::from(coverage);
    let a = 0xffff - s[3] * ma / 255;
    for (c, sc) in d.iter_mut().zip(s) {
        *c = ((u32::from(*c) * a + sc * ma) / 255).to_be_bytes()[2];
    }
}

const fn normalize_blend(sum: u16) -> u8 {
    let wide = sum + (sum >> 8);
    (wide + 1 + (wide >> 8)).to_le_bytes()[1]
}

fn fill_row(row: &mut [[u8; 4]], color: [u8; 4]) {
    if color[3] == 255 {
        row.fill(color);
        return;
    }
    let remaining = 255 - u16::from(color[3]);
    for pixel in row {
        for k in 0..4 {
            let sum = u16::from(pixel[k]) * remaining + u16::from(color[k]) * 255;
            pixel[k] = normalize_blend(sum);
        }
    }
}

fn blend_mask(row: &mut [[u8; 4]], mask: &[u8], src: [u32; 4], color: [u8; 4]) {
    if color[3] == 255 {
        for (pixel, &coverage) in row.iter_mut().zip(mask) {
            let alpha = u16::from(coverage);
            for k in 0..4 {
                let sum = u16::from(pixel[k]) * (255 - alpha) + u16::from(color[k]) * alpha;
                pixel[k] = normalize_blend(sum);
            }
        }
    } else {
        for (pixel, &coverage) in row.iter_mut().zip(mask) {
            over_px(pixel, src, coverage);
        }
    }
}

fn draw_uniform_row(row: &mut [[u8; 4]], mask: &[u8], src: [u32; 4]) {
    let color = src.map(|c| c.to_be_bytes()[2]);
    let (blocks, tail) = row.as_chunks_mut::<16>();
    let (masks, rest) = mask.as_chunks::<16>();
    for (pixels, m) in blocks.iter_mut().zip(masks) {
        if *m == [255; 16] {
            fill_row(pixels, color);
        } else if *m != [0; 16] {
            blend_mask(pixels, m, src, color);
        }
    }
    blend_mask(tail, rest, src, color);
}

fn draw_image_row(d_row: &mut [[u8; 4]], s_row: &[[u8; 4]], m_row: &[u8]) {
    for ((d, sp), &ma) in d_row.iter_mut().zip(s_row).zip(m_row) {
        match (ma, sp[3]) {
            (0, _) | (_, 0) => {}
            (255, 255) => *d = *sp,
            _ => over_px(d, sp.map(|v| u32::from(v) * 0x101), ma),
        }
    }
}

impl Image {
    pub fn draw_uniform(&mut self, r: IRect, src: [u32; 4], mask: AlphaRef<'_>) {
        if r.empty() {
            return;
        }
        let w = index(r.dx());
        let dst_stride = self.stride();
        let mask_stride = mask.stride();
        let mut d_off = self.offset(r.x0, r.y0);
        let mut m_off = mask.offset(r.x0, r.y0);
        for _ in r.y0..r.y1 {
            let (d_row, _) = self.pix[d_off..d_off + w * 4].as_chunks_mut::<4>();
            let m_row = &mask.pix[m_off..m_off + w];
            draw_uniform_row(d_row, m_row, src);
            d_off += dst_stride;
            m_off += mask_stride;
        }
    }

    pub fn draw_image(&mut self, r: IRect, src: &Self, mask: AlphaRef<'_>) {
        if r.empty() {
            return;
        }
        let w = index(r.dx());
        let dst_stride = self.stride();
        let src_stride = src.stride();
        let mask_stride = mask.stride();
        let mut d_off = self.offset(r.x0, r.y0);
        let mut s_off = src.offset(r.x0, r.y0);
        let mut m_off = mask.offset(r.x0, r.y0);
        for _ in r.y0..r.y1 {
            let (d_row, _) = self.pix[d_off..d_off + w * 4].as_chunks_mut::<4>();
            let (s_row, _) = src.pix[s_off..s_off + w * 4].as_chunks::<4>();
            draw_image_row(d_row, s_row, &mask.pix[m_off..m_off + w]);
            d_off += dst_stride;
            s_off += src_stride;
            m_off += mask_stride;
        }
    }

    pub fn fill_over(&mut self, r: IRect, src: [u32; 4]) {
        let r = r.intersect(self.rect);
        if r.empty() {
            return;
        }
        let w = index(r.dx());
        let dst_stride = self.stride();
        let mut d_off = self.offset(r.x0, r.y0);
        for _ in r.y0..r.y1 {
            let (d_row, _) = self.pix[d_off..d_off + w * 4].as_chunks_mut::<4>();
            fill_row(d_row, src.map(|c| c.to_be_bytes()[2]));
            d_off += dst_stride;
        }
    }
}
