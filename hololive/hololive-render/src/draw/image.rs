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

const M: u64 = 0xffff;

const fn low8(v: u64) -> u8 {
    v.to_le_bytes()[0]
}

fn over_lut(src: [u32; 4]) -> [[u8; 256]; 4] {
    let a = (M - u64::from(src[3])) * 0x101;
    std::array::from_fn(|k| {
        let sk = u64::from(src[k]);
        std::array::from_fn(|c| {
            let c64 = u64::try_from(c).unwrap_or(0);
            low8((c64 * a / M + sk) >> 8)
        })
    })
}

fn apply_lut(d: &mut [u8; 4], lut: &[[u8; 256]; 4]) {
    d[0] = lut[0][usize::from(d[0])];
    d[1] = lut[1][usize::from(d[1])];
    d[2] = lut[2][usize::from(d[2])];
    d[3] = lut[3][usize::from(d[3])];
}

fn over_px(d: &mut [u8; 4], s: [u32; 4], ma: u32) {
    let ma = u64::from(ma);
    let a = (M - u64::from(s[3]) * ma / M) * 0x101;
    for (c, sc) in d.iter_mut().zip(s) {
        *c = low8(((u64::from(*c) * a + u64::from(sc) * ma) / M) >> 8);
    }
}

fn over_full_px(d: &mut [u8; 4], s: [u32; 4]) {
    let a = (M - u64::from(s[3])) * 0x101;
    for (c, sc) in d.iter_mut().zip(s) {
        *c = low8((u64::from(*c) * a / M + u64::from(sc)) >> 8);
    }
}

fn draw_uniform_row(d_row: &mut [[u8; 4]], m_row: &[u8], src: [u32; 4], lut: &[[u8; 256]; 4]) {
    for (d, &ma) in d_row.iter_mut().zip(m_row) {
        match ma {
            0 => {}
            255 => apply_lut(d, lut),
            _ => over_px(d, src, u32::from(ma) * 0x101),
        }
    }
}

fn draw_image_row(d_row: &mut [[u8; 4]], s_row: &[[u8; 4]], m_row: &[u8]) {
    for ((d, sp), &ma) in d_row.iter_mut().zip(s_row).zip(m_row) {
        match (ma, sp[3]) {
            (0, _) => {}
            (255, 255) => *d = *sp,
            (255, _) => over_full_px(d, sp.map(|v| u32::from(v) * 0x101)),
            _ => over_px(d, sp.map(|v| u32::from(v) * 0x101), u32::from(ma) * 0x101),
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
        let lut = over_lut(src);
        for _ in r.y0..r.y1 {
            let (d_row, _) = self.pix[d_off..d_off + w * 4].as_chunks_mut::<4>();
            draw_uniform_row(d_row, &mask.pix[m_off..m_off + w], src, &lut);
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
        let lut = over_lut(src);
        for _ in r.y0..r.y1 {
            let (d_row, _) = self.pix[d_off..d_off + w * 4].as_chunks_mut::<4>();
            for d in d_row {
                apply_lut(d, &lut);
            }
            d_off += dst_stride;
        }
    }
}
