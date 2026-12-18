use super::color::{PremulRgba16, Rgba, normalize_blend};

fn blend_over(dst: &mut [u8; 4], src: PremulRgba16, coverage: u8) {
    let mask = u32::from(coverage);
    let channels = src.channels();
    let remaining = 0xffff - channels[3] * mask / 255;
    for (channel, source) in dst.iter_mut().zip(channels) {
        let mixed = u32::from(*channel) * remaining + source * mask;
        *channel = (mixed / 255).to_be_bytes()[2];
    }
}

pub fn fill_row(row: &mut [[u8; 4]], color: [u8; 4]) {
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

fn blend_mask(row: &mut [[u8; 4]], mask: &[u8], src: PremulRgba16, color: [u8; 4]) {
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
            blend_over(pixel, src, coverage);
        }
    }
}

pub fn draw_uniform_row(row: &mut [[u8; 4]], mask: &[u8], source: Rgba) {
    let color = source.channels();
    let src = source.wide();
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

pub fn draw_image_row(d_row: &mut [[u8; 4]], s_row: &[[u8; 4]], m_row: &[u8]) {
    for ((d, sp), &ma) in d_row.iter_mut().zip(s_row).zip(m_row) {
        match (ma, sp[3]) {
            (0, _) | (_, 0) => {}
            (255, 255) => *d = *sp,
            _ => blend_over(d, PremulRgba16::from_pixel(*sp), ma),
        }
    }
}
