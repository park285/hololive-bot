pub mod calendar;
pub mod decode;
mod draw;
pub mod fonts;
#[cfg(test)]
mod golden;
pub mod help;
mod photo;
pub mod schedulecard;

pub use photo::{Photo, PhotoSizeError};

pub const OUTPUT_WIDTH: usize = 2880;
pub const OUTPUT_HEIGHT: usize = 3840;
pub const CARD_CONTENT_TYPE: &str = decode::Format::Png.content_type();
