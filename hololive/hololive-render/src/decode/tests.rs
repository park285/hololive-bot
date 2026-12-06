use image_webp::WebPEncoder;
use jpeg_encoder::{ColorType, Encoder};

use super::{
    ContentTypeError, DecodeError, Format, MAX_ENCODED_BYTES, MediaTypeError, Rgba8, decode,
};

const ACCEPTED: [(&str, Format); 11] = [
    ("image/jpeg", Format::Jpeg),
    ("IMAGE/JPEG", Format::Jpeg),
    ("image/jpeg ; q=1", Format::Jpeg),
    ("image/jpeg; name=\"a b\"", Format::Jpeg),
    ("image/jpeg; x*=utf-8''%41", Format::Jpeg),
    ("image/jpeg; x=a;", Format::Jpeg),
    ("image/png", Format::Png),
    ("  image/png  ", Format::Png),
    ("Image/Png; charset=binary", Format::Png),
    ("image/webp", Format::Webp),
    ("image/webp;", Format::Webp),
];

const MALFORMED: [(&str, MediaTypeError); 12] = [
    ("", MediaTypeError::NoMediaType),
    ("/jpeg", MediaTypeError::NoMediaType),
    ("image/", MediaTypeError::ExpectedSubtype),
    ("image/jpeg\tx", MediaTypeError::TrailingContent),
    ("image/jpeg,image/png", MediaTypeError::TrailingContent),
    ("image/jpeg/x", MediaTypeError::TrailingContent),
    ("image/jpeg; ;", MediaTypeError::InvalidParameter),
    ("image/jpeg;;", MediaTypeError::InvalidParameter),
    ("image/jpeg; charset", MediaTypeError::InvalidParameter),
    (
        "image/jpeg; name=\"unterminated",
        MediaTypeError::InvalidParameter,
    ),
    ("image/jpeg; A=1; a=2", MediaTypeError::DuplicateParameter),
    ("image/jpeg; a=1; a=2", MediaTypeError::DuplicateParameter),
];

const NOT_ALLOWED: [(&str, &str); 6] = [
    ("image", "image"),
    ("image/gif", "image/gif"),
    ("image/jpg", "image/jpg"),
    ("image/pjpeg", "image/pjpeg"),
    ("image/svg+xml", "image/svg+xml"),
    ("text/html", "text/html"),
];

#[test]
fn content_types_follow_the_reference_media_type_rules() {
    for (raw, format) in ACCEPTED {
        assert_eq!(Format::from_content_type(raw), Ok(format), "{raw:?}");
    }
    for (raw, err) in MALFORMED {
        assert_eq!(
            Format::from_content_type(raw),
            Err(ContentTypeError::Malformed(err)),
            "{raw:?}"
        );
    }
    for (raw, media_type) in NOT_ALLOWED {
        assert_eq!(
            Format::from_content_type(raw),
            Err(ContentTypeError::NotAllowed(media_type.to_owned())),
            "{raw:?}"
        );
    }
    assert_eq!(
        Format::from_content_type("image/jpeg; a=1; a=1"),
        Ok(Format::Jpeg)
    );
}

fn sample(width: u32, height: u32) -> Vec<u8> {
    (0..height)
        .flat_map(|y| (0..width).map(move |x| (x, y)))
        .flat_map(|(x, y)| {
            let r = u8::try_from(x * 255 / width.max(2)).expect("red");
            let g = u8::try_from(y * 255 / height.max(2)).expect("green");
            [r, g, 128, u8::try_from(64 + (x + y) % 128).expect("alpha")]
        })
        .collect()
}

fn opaque(rgba: &[u8]) -> Vec<u8> {
    rgba.as_chunks::<4>()
        .0
        .iter()
        .flat_map(|p| [p[0], p[1], p[2]])
        .collect()
}

fn jpeg_bytes(width: u16, height: u16) -> Vec<u8> {
    let rgb = opaque(&sample(u32::from(width), u32::from(height)));
    let mut out = Vec::new();
    Encoder::new(&mut out, 95)
        .encode(&rgb, width, height, ColorType::Rgb)
        .expect("encode jpeg");
    out
}

fn png_bytes(width: u32, height: u32, data: Option<&[u8]>) -> Vec<u8> {
    let mut out = Vec::new();
    let mut encoder = png::Encoder::new(&mut out, width, height);
    encoder.set_color(png::ColorType::Rgba);
    encoder.set_depth(png::BitDepth::Eight);
    let mut writer = encoder.write_header().expect("png header");
    if let Some(data) = data {
        writer.write_image_data(data).expect("png data");
    }
    drop(writer);
    out
}

fn webp_bytes(width: u32, height: u32) -> Vec<u8> {
    let mut out = Vec::new();
    WebPEncoder::new(&mut out)
        .encode(
            &sample(width, height),
            width,
            height,
            image_webp::ColorType::Rgba8,
        )
        .expect("encode webp");
    out
}

fn expect_size(result: Result<Rgba8, DecodeError>, width: u16, height: u16) -> Rgba8 {
    let img = result.expect("decode");
    assert_eq!((img.width, img.height), (width, height));
    assert_eq!(
        img.pixels.len(),
        usize::from(width) * usize::from(height) * 4
    );
    img
}

#[test]
fn lossless_formats_round_trip_straight_rgba() {
    let rgba = sample(37, 21);
    let png = expect_size(decode(&png_bytes(37, 21, Some(&rgba)), Format::Png), 37, 21);
    assert_eq!(png.pixels, rgba);
    let webp = expect_size(decode(&webp_bytes(37, 21), Format::Webp), 37, 21);
    assert_eq!(webp.pixels, rgba);
}

#[test]
fn jpeg_decodes_opaque_rgba_close_to_the_source() {
    let img = expect_size(decode(&jpeg_bytes(64, 48), Format::Jpeg), 64, 48);
    assert!(img.pixels.as_chunks::<4>().0.iter().all(|p| p[3] == 255));
    let want = opaque(&sample(64, 48));
    let worst = opaque(&img.pixels)
        .iter()
        .zip(&want)
        .map(|(a, b)| a.abs_diff(*b))
        .max()
        .unwrap_or(0);
    assert!(worst <= 24, "worst channel error {worst}");
}

fn patch_jpeg_size(mut data: Vec<u8>, width: u16, height: u16) -> Vec<u8> {
    let sof = data
        .windows(2)
        .position(|w| w == [0xFF, 0xC0])
        .expect("baseline frame marker");
    data[sof + 5..sof + 7].copy_from_slice(&height.to_be_bytes());
    data[sof + 7..sof + 9].copy_from_slice(&width.to_be_bytes());
    data
}

fn patch_vp8l_size(mut data: Vec<u8>, width: u32, height: u32) -> Vec<u8> {
    assert_eq!(&data[12..16], b"VP8L");
    let at = 21;
    let old = u32::from_le_bytes(data[at..at + 4].try_into().expect("vp8l header"));
    let header = (old & !0x0FFF_FFFF) | (width - 1) | ((height - 1) << 14);
    data[at..at + 4].copy_from_slice(&header.to_le_bytes());
    data
}

fn assert_exceeds(result: Result<Rgba8, DecodeError>, width: u32, height: u32) {
    match result {
        Err(DecodeError::DimensionsExceed {
            width: w,
            height: h,
        }) => {
            assert_eq!((w, h), (width, height));
        }
        other => panic!("expected oversized dimensions, got {other:?}"),
    }
}

#[test]
fn oversized_headers_are_rejected_before_pixel_decoding() {
    let jpeg = patch_jpeg_size(jpeg_bytes(16, 16), 60_000, 60_000);
    assert_exceeds(decode(&jpeg, Format::Jpeg), 60_000, 60_000);
    let png = png_bytes(60_000, 60_000, None);
    assert!(png.len() < 128, "bomb fixture stays tiny");
    assert_exceeds(decode(&png, Format::Png), 60_000, 60_000);
    let webp = patch_vp8l_size(webp_bytes(1, 1), 16_384, 16_384);
    assert_exceeds(decode(&webp, Format::Webp), 16_384, 16_384);
    let wide = patch_jpeg_size(jpeg_bytes(16, 16), 4097, 1);
    assert_exceeds(decode(&wide, Format::Jpeg), 4097, 1);
}

#[test]
fn pixel_budget_is_checked_after_the_dimension_limit() {
    let jpeg = patch_jpeg_size(jpeg_bytes(16, 16), 4096, 4096);
    assert!(matches!(
        decode(&jpeg, Format::Jpeg),
        Err(DecodeError::PixelsExceed { pixels: 16_777_216 })
    ));
    let png = png_bytes(4096, 2049, None);
    assert!(matches!(
        decode(&png, Format::Png),
        Err(DecodeError::PixelsExceed { pixels: 8_392_704 })
    ));
    let webp = patch_vp8l_size(webp_bytes(1, 1), 4096, 4096);
    assert!(matches!(
        decode(&webp, Format::Webp),
        Err(DecodeError::PixelsExceed { pixels: 16_777_216 })
    ));
}

fn riff(chunks: &[Chunk<'_>]) -> Vec<u8> {
    let mut body = b"WEBP".to_vec();
    for (tag, payload) in chunks {
        body.extend_from_slice(*tag);
        body.extend_from_slice(&u32::try_from(payload.len()).expect("chunk").to_le_bytes());
        body.extend_from_slice(payload);
        if payload.len() % 2 == 1 {
            body.push(0);
        }
    }
    let mut out = b"RIFF".to_vec();
    out.extend_from_slice(&u32::try_from(body.len()).expect("riff").to_le_bytes());
    out.extend(body);
    out
}

type Chunk<'a> = (&'a [u8; 4], Vec<u8>);

fn vp8x(flags: u8, width: u32, height: u32) -> Vec<u8> {
    let mut out = vec![flags, 0, 0, 0];
    out.extend_from_slice(&(width - 1).to_le_bytes()[..3]);
    out.extend_from_slice(&(height - 1).to_le_bytes()[..3]);
    out
}

fn vp8l_payload() -> Vec<u8> {
    let tiny = webp_bytes(1, 1);
    let len =
        usize::try_from(u32::from_le_bytes(tiny[16..20].try_into().expect("len"))).expect("len");
    tiny[20..20 + len].to_vec()
}

#[test]
fn webp_canvas_overflow_is_a_header_error() {
    for side in [46_341, 65_536] {
        let data = riff(&[(b"VP8X", vp8x(0, side, side)), (b"VP8L", vp8l_payload())]);
        assert!(
            matches!(decode(&data, Format::Webp), Err(DecodeError::Header(_))),
            "{side}"
        );
    }
}

#[test]
fn animated_webp_is_rejected_at_the_pixel_stage() {
    let mut frame = vec![0; 16];
    frame.extend_from_slice(b"VP8L");
    let payload = vp8l_payload();
    frame.extend_from_slice(&u32::try_from(payload.len()).expect("len").to_le_bytes());
    frame.extend_from_slice(&payload);
    let data = riff(&[
        (b"VP8X", vp8x(0b0000_0010, 1, 1)),
        (b"ANIM", vec![0; 6]),
        (b"ANMF", frame),
    ]);
    assert!(matches!(
        decode(&data, Format::Webp),
        Err(DecodeError::Animated)
    ));
}

#[test]
fn truncated_bodies_fail_after_a_valid_header() {
    let rgba = sample(64, 64);
    let cases = [
        (jpeg_bytes(64, 64), Format::Jpeg),
        (png_bytes(64, 64, Some(&rgba)), Format::Png),
        (webp_bytes(64, 64), Format::Webp),
    ];
    for (data, format) in cases {
        let cut = &data[..data.len() * 3 / 5];
        assert!(
            matches!(decode(cut, format), Err(DecodeError::Pixels(_))),
            "{format:?}: {:?}",
            decode(cut, format)
        );
        assert!(
            matches!(decode(&data[..8], format), Err(DecodeError::Header(_))),
            "{format:?} header cut"
        );
    }
}

#[test]
fn bodies_of_another_format_are_rejected_as_headers() {
    let gif = b"GIF89a\x01\x00\x01\x00\x00\x00\x00;".to_vec();
    let png = png_bytes(4, 4, Some(&sample(4, 4)));
    for (data, format) in [
        (gif.clone(), Format::Png),
        (gif.clone(), Format::Jpeg),
        (gif, Format::Webp),
        (png.clone(), Format::Jpeg),
        (png, Format::Webp),
        (jpeg_bytes(4, 4), Format::Png),
    ] {
        assert!(
            matches!(decode(&data, format), Err(DecodeError::Header(_))),
            "{format:?}"
        );
    }
}

#[test]
fn encoded_size_limit_is_inclusive() {
    let at_limit = vec![0; MAX_ENCODED_BYTES];
    assert!(matches!(
        decode(&at_limit, Format::Png),
        Err(DecodeError::Header(_))
    ));
    let over = vec![0; MAX_ENCODED_BYTES + 1];
    for format in [Format::Jpeg, Format::Png, Format::Webp] {
        assert!(matches!(
            decode(&over, format),
            Err(DecodeError::TooLarge { len }) if len == MAX_ENCODED_BYTES + 1
        ));
    }
}

#[test]
fn errors_keep_the_cause_out_of_the_message() {
    let err = decode(b"not an image", Format::Png).expect_err("garbage");
    assert_eq!(err.to_string(), "decode calendar photo config");
    assert!(std::error::Error::source(&err).is_some());
    let err = Format::from_content_type("").expect_err("empty");
    assert_eq!(err.to_string(), "parse calendar photo content type");
    assert_eq!(
        std::error::Error::source(&err).map(ToString::to_string),
        Some("mime: no media type".to_owned())
    );
}

#[test]
fn png_compressed_icc_profile_does_not_block_decoding() {
    let data = include_bytes!("tests/iccp-bomb.png");
    assert!(data.len() < 128 << 10, "fixture stays small");
    let img = decode(data, Format::Png).expect("iCCP is ignored like the reference decoder");
    assert_eq!((img.width, img.height), (3, 2));
    assert_eq!(&img.pixels[..4], &[10, 20, 90, 100]);
}

#[test]
fn largest_accepted_png_decodes_within_the_crate_limit() {
    let mut out = Vec::new();
    let mut encoder = png::Encoder::new(&mut out, 4096, 2048);
    encoder.set_color(png::ColorType::Rgba);
    encoder.set_depth(png::BitDepth::Sixteen);
    encoder.set_compression(png::Compression::Fastest);
    let mut writer = encoder.write_header().expect("png header");
    writer
        .write_image_data(&vec![0x80; 4096 * 2048 * 8])
        .expect("png data");
    writer.finish().expect("png finish");
    assert!(out.len() <= MAX_ENCODED_BYTES);
    let img = decode(&out, Format::Png).expect("max-size png");
    assert_eq!((img.width, img.height), (4096, 2048));
    assert!(img.pixels.iter().all(|&v| v == 0x80));
}
