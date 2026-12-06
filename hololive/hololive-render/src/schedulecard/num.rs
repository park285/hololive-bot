#[expect(
    clippy::cast_possible_truncation,
    reason = "Go int(f) truncates toward zero and every caller passes pixel-scale values"
)]
pub const fn trunc(x: f64) -> i32 {
    x as i32
}

pub const fn floor(x: f64) -> i32 {
    trunc(x.floor())
}

pub const fn ceil(x: f64) -> i32 {
    trunc(x.ceil())
}

pub const fn round(x: f64) -> i32 {
    trunc(x.round())
}

#[expect(
    clippy::cast_possible_truncation,
    clippy::cast_sign_loss,
    reason = "Go uint8(f) conversion of values already clamped to the byte range"
)]
pub const fn byte(x: f64) -> u8 {
    x as u8
}

#[expect(
    clippy::cast_precision_loss,
    reason = "counts and pixel sizes stay far below 2^52"
)]
pub const fn float(n: usize) -> f64 {
    n as f64
}

#[expect(
    clippy::cast_possible_truncation,
    reason = "device coordinates handed to tiny-skia fit in f32 like Go's float32 rasterizer input"
)]
pub const fn narrow(x: f64) -> f32 {
    x as f32
}

#[expect(
    clippy::cast_sign_loss,
    reason = "callers pass coordinates already clamped to non-negative image bounds"
)]
pub const fn index(i: i32) -> usize {
    i as usize
}

#[expect(
    clippy::cast_possible_truncation,
    clippy::cast_possible_wrap,
    reason = "image dimensions fit in i32"
)]
pub const fn int(n: usize) -> i32 {
    n as i32
}
