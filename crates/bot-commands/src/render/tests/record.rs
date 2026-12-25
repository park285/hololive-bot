use bytes::Bytes;
use hololive_shared::hex::hex;
use hololive_shared::sha256::sha256;

use super::support::png;
use crate::render::record::{
    SHARED_MAX_BYTES, content_hash, encode, encoded_size, is_card_image, open,
};

fn hash() -> [u8; 32] {
    sha256(b"abc")
}

#[test]
fn a_single_png_keeps_the_record_format_and_jpeg_is_rejected() {
    let png = png(8, 1);
    let record = encode(&hash(), &png).expect("encodable");
    assert_eq!(
        hex(&record),
        "ba7816bf8f01cfea414140de5dae2223b00361a396177a9cb410ff61f20015ad00000000000000400000000000000001000000000000000889504e470d0a1a0a"
    );
    assert_eq!(open(record, &hash()), Some(Bytes::from(png)));
    assert!(encode(&hash(), &[0xff, 0xd8, 0xff, 1]).is_none());
}

#[test]
fn open_rejects_other_hashes_and_corrupt_bodies() {
    let image = Bytes::from(png(12, 1));
    let record = encode(&hash(), &image).expect("encodable");
    assert_eq!(open(record.clone(), &hash()), Some(image));
    let other: [u8; 32] = sha256(b"abd");
    assert_eq!(open(record.clone(), &other), None);
    assert_eq!(open(record[..32].to_vec(), &hash()), None);

    let mut size = record.clone();
    size[39] ^= 1;
    assert_eq!(open(size, &hash()), None);

    let mut trailing = record.clone();
    trailing.push(0);
    assert_eq!(open(trailing, &hash()), None);

    let mut not_image = record.clone();
    not_image[56] = 0;
    assert_eq!(open(not_image, &hash()), None);

    let mut zero_pages = record;
    zero_pages[47] = 0;
    assert_eq!(open(zero_pages, &hash()), None);
}

#[test]
fn a_new_render_revision_rejects_records_of_the_same_content() {
    let image = Bytes::from(png(8, 1));
    let record = encode(&content_hash(12, "content"), &image).expect("encodable");
    assert_eq!(
        open(record.clone(), &content_hash(12, "content")),
        Some(image)
    );
    assert_eq!(open(record, &content_hash(13, "content")), None);
}

#[test]
fn encoded_size_enforces_the_shared_budget() {
    assert_eq!(encoded_size(&[]), None);
    let overhead = 32 + 16 + 8;
    let fits = png(SHARED_MAX_BYTES - overhead, 1);
    assert_eq!(encoded_size(&fits), Some(SHARED_MAX_BYTES));
    let over = png(SHARED_MAX_BYTES - overhead + 1, 1);
    assert_eq!(encoded_size(&over), None);
    assert!(encode(&hash(), &over).is_none());
}

#[test]
fn card_images_require_a_png_signature() {
    assert!(!is_card_image(&[0xff, 0xd8, 0xff]));
    assert!(is_card_image(&[
        0x89, b'P', b'N', b'G', b'\r', b'\n', 0x1a, b'\n'
    ]));
    assert!(!is_card_image(&[0xff, 0xd8]));
    assert!(!is_card_image(b"GIF89a"));
}
