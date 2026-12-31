use std::io::Write;

use flate2::Compression;
use flate2::write::GzEncoder;

use super::{CryptoError, MODE_GZIP, UPSTREAM_LIMIT, decrypt_proto, encrypt_proto, md5, seal};

fn decode_hex(text: &str) -> Vec<u8> {
    text.as_bytes()
        .as_chunks::<2>()
        .0
        .iter()
        .map(|pair| {
            let text = std::str::from_utf8(pair).expect("ascii hex");
            u8::from_str_radix(text, 16).expect("hex byte")
        })
        .collect()
}

#[test]
fn proto_enc_matches_independent_empty_aes_cbc_and_gzip_wire_vectors() {
    let ticks = 638_000_000_000_000_000_u64;
    let key = b"fixture-secret";
    let empty = decode_hex("0000000000");
    let plain = decode_hex("000000001c0a0000080000b3a69ea1da08d72c0c244a3d9f1f226ffac545ad26c8");
    let gzip = decode_hex(
        "000000003c0a0001080000b3a69ea1da089284f17a848fae2661df72eb27f5a3a4b099251ebfd1ee9b507ceeece8939d2e3810a15fe0d7d45bc6c44f1913afaebe",
    );

    assert_eq!(encrypt_proto(b"", key, ticks).expect("empty"), empty);
    assert_eq!(decrypt_proto(&empty, key).expect("empty").as_slice(), b"");
    assert_eq!(encrypt_proto(b"payload", key, ticks).expect("plain"), plain);
    assert_eq!(
        decrypt_proto(&plain, key).expect("plain").as_slice(),
        b"payload"
    );
    assert_eq!(
        decrypt_proto(&gzip, key).expect("gzip").as_slice(),
        "hello ".repeat(400).as_bytes()
    );

    for size in [2048_usize, 2049] {
        let payload = vec![7u8; size];
        let frame = encrypt_proto(&payload, key, ticks).expect("encrypt");
        assert_eq!(frame[7], u8::from(size > 2048));
        assert_eq!(
            decrypt_proto(&frame, key).expect("decrypt").as_slice(),
            payload.as_slice()
        );
    }
}

#[test]
fn outer_compression_unknown_inner_modes_and_excessive_inner_output_fail_closed() {
    let frame = encrypt_proto(b"payload", b"test", 638_000_000_000_000_000).expect("encrypt");
    for (offset, value) in [(0, 1), (0, 255), (7, 2), (8, 9)] {
        let mut changed = frame.clone();
        changed[offset] = value;
        assert!(
            decrypt_proto(&changed, b"test").is_err(),
            "{offset}={value}"
        );
    }
    let oversized = encrypt_proto(
        &vec![0u8; UPSTREAM_LIMIT + 1],
        b"test",
        638_000_000_000_000_000,
    )
    .expect("oversized");
    assert_eq!(
        decrypt_proto(&oversized, b"test"),
        Err(CryptoError::DecompressedLimit)
    );
}

#[test]
fn bytes_after_the_gzip_member_fail_closed() {
    let ticks = 638_000_000_000_000_000;
    let mut encoder = GzEncoder::new(Vec::new(), Compression::default());
    encoder.write_all(b"payload").expect("gzip");
    let member = encoder.finish().expect("gzip");

    let exact = seal(&member, MODE_GZIP, b"test", ticks).expect("seal");
    assert_eq!(
        decrypt_proto(&exact, b"test").expect("exact").as_slice(),
        b"payload"
    );
    for trailing in [&b"\0"[..], b"junk", member.as_slice()] {
        let extended = [member.as_slice(), trailing].concat();
        let frame = seal(&extended, MODE_GZIP, b"test", ticks).expect("seal");
        assert_eq!(
            decrypt_proto(&frame, b"test"),
            Err(CryptoError::Gzip),
            "{trailing:?}"
        );
    }
}

#[test]
fn md5_matches_rfc_1321_vectors_across_block_and_part_boundaries() {
    let digits = "1234567890".repeat(8);
    let long = "a".repeat(200);
    let two_blocks = "k".repeat(128);
    let cases: [(&[&str], &str); 8] = [
        (&[""], "d41d8cd98f00b204e9800998ecf8427e"),
        (&["abc"], "900150983cd24fb0d6963f7d28e17f72"),
        (&["message ", "digest"], "f96b697d7cb7938d525a2f31aaf161d0"),
        (
            &["ABCDEFGHIJKLMNOPQRSTUVWXYZabcdefghijklmnopqrstuvwxyz0123456789"],
            "d174ab98d277d9f5a5611c2c9f419d9f",
        ),
        (&[digits.as_str()], "57edf4a22be3c955ac49da2e2107b67a"),
        (
            &[&digits[..7], &digits[7..71], &digits[71..]],
            "57edf4a22be3c955ac49da2e2107b67a",
        ),
        (&[long.as_str()], "887f30b43b2867f4a9accceee7d16e6c"),
        (
            &[&two_blocks[..64], &two_blocks[64..]],
            "f482d48b15f0276fc01db6d687a1be3e",
        ),
    ];
    for (parts, want) in cases {
        let bytes: Vec<&[u8]> = parts.iter().map(|part| part.as_bytes()).collect();
        assert_eq!(md5(&bytes).as_slice(), decode_hex(want), "{parts:?}");
    }
}
