use std::fmt::Write as _;

pub mod identity;
pub mod maintenance;
pub mod payload;
pub mod render;
pub mod runner;

fn hex(bytes: &[u8]) -> String {
    bytes
        .iter()
        .fold(String::with_capacity(bytes.len() * 2), |mut text, byte| {
            write!(text, "{byte:02x}").expect("write to string");
            text
        })
}
