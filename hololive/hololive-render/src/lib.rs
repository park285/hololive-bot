pub mod decode;
pub mod draw;
pub mod fonts;
#[cfg(feature = "test-support")]
pub mod golden;
pub mod help;
mod photo;

pub use photo::{Photo, PhotoError, Premultiplied16};

pub const OUTPUT_WIDTH: usize = 2880;
pub const OUTPUT_HEIGHT: usize = 3840;
pub const CARD_CONTENT_TYPE: &str = decode::Format::Png.content_type();
