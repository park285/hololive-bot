use percent_encoding::{AsciiSet, NON_ALPHANUMERIC};

pub mod contracts;
pub mod youtube;

pub const PATH_SEGMENT: &AsciiSet = &NON_ALPHANUMERIC
    .remove(b'-')
    .remove(b'_')
    .remove(b'.')
    .remove(b'~');
