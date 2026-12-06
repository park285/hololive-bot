use bytes::Bytes;
use hololive_shared::youtube::hex;
use sha2::{Digest, Sha256};

use super::support::jpeg;
use crate::bot::render::record::{SHARED_MAX_BYTES, encode, encoded_size, is_card_image, open};

const GO_RECORD: &str = "ba7816bf8f01cfea414140de5dae2223b00361a396177a9cb410ff61f20015ad000000000000004e00000000000000020000000000000004ffd8ff01000000000000000a89504e470d0a1a0a0203";

fn go_pages() -> Vec<Bytes> {
    vec![
        Bytes::from_static(&[0xff, 0xd8, 0xff, 1]),
        Bytes::from_static(&[0x89, b'P', b'N', b'G', b'\r', b'\n', 0x1a, b'\n', 2, 3]),
    ]
}

fn hash() -> [u8; 32] {
    Sha256::digest(b"abc").into()
}

#[test]
fn encode_matches_the_go_record_bytes() {
    let record = encode(&hash(), &go_pages()).expect("encodable");
    assert_eq!(hex(&record), GO_RECORD);
    assert_eq!(open(record, &hash()), Some(go_pages()));
}

#[test]
fn open_rejects_other_hashes_and_corrupt_bodies() {
    let record = encode(&hash(), &go_pages()).expect("encodable");
    let other: [u8; 32] = Sha256::digest(b"abd").into();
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
fn encoded_size_enforces_page_count_and_the_shared_budget() {
    assert_eq!(encoded_size(&[]), None);
    let nine: Vec<Bytes> = (0..9).map(|i| Bytes::from(jpeg(8, i))).collect();
    assert_eq!(encoded_size(&nine), None);
    let overhead = 32 + 16 + 8;
    let fits = vec![Bytes::from(jpeg(SHARED_MAX_BYTES - overhead, 1))];
    assert_eq!(encoded_size(&fits), Some(SHARED_MAX_BYTES));
    let over = vec![Bytes::from(jpeg(SHARED_MAX_BYTES - overhead + 1, 1))];
    assert_eq!(encoded_size(&over), None);
    assert!(encode(&hash(), &over).is_none());
}

#[test]
fn card_images_are_jpeg_or_png_by_signature() {
    assert!(is_card_image(&[0xff, 0xd8, 0xff]));
    assert!(is_card_image(&[
        0x89, b'P', b'N', b'G', b'\r', b'\n', 0x1a, b'\n'
    ]));
    assert!(!is_card_image(&[0xff, 0xd8]));
    assert!(!is_card_image(b"GIF89a"));
}
