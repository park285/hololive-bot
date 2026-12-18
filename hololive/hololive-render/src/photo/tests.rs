use super::{Photo, PhotoError, Rgba8};

#[test]
fn owned_photo_reuses_storage_and_matches_wide_alpha_for_all_bytes() {
    let mut pixels = Vec::with_capacity(256 * 256 * 4);
    for alpha in 0..=u8::MAX {
        for red in 0..=u8::MAX {
            pixels.extend_from_slice(&[red, 255 - red, red ^ alpha, alpha]);
        }
    }
    let borrowed = Photo::from_rgba8(256, 256, &pixels).expect("borrowed");
    let ptr = pixels.as_ptr();
    let owned = Photo::try_from(Rgba8 {
        width: 256,
        height: 256,
        pixels,
    })
    .expect("owned");
    assert_eq!(ptr, owned.image().pixels.as_ptr());
    assert_eq!(owned, borrowed);

    for (i, pixel) in owned.image().pixels.as_chunks::<4>().0.iter().enumerate() {
        let [red, alpha, ..] = i.to_le_bytes();
        let wide = |c| (u32::from(c) * 257 * (u32::from(alpha) * 257) / 65535).to_be_bytes()[2];
        assert_eq!(
            *pixel,
            [wide(red), wide(255 - red), wide(red ^ alpha), alpha]
        );
    }
}

#[test]
fn owned_and_borrowed_photos_share_input_validation() {
    for (width, height, len) in [
        (0, 1, 0),
        (1, 1, 3),
        (1, 1, 5),
        (4097, 1, 4097 * 4),
        (u16::MAX, u16::MAX, 0),
    ] {
        let pixels = vec![0; len];
        let expected = Photo::from_rgba8(width, height, &pixels);
        assert_eq!(
            Photo::try_from(Rgba8 {
                width,
                height,
                pixels
            }),
            expected
        );
    }
}

#[test]
fn oversized_photo_reports_its_dimensions() {
    assert_eq!(
        Photo::from_rgba8(5000, 100, &vec![0; 4096 * 100 * 4]),
        Err(PhotoError::DimensionsTooLarge {
            width: 5000,
            height: 100,
            max: 4096
        })
    );
    assert_eq!(
        Photo::from_rgba8(1, 4097, &[]),
        Err(PhotoError::DimensionsTooLarge {
            width: 1,
            height: 4097,
            max: 4096
        })
    );
    assert!(Photo::from_rgba8(4096, 1, &vec![0; 4096 * 4]).is_ok());
}

#[test]
fn photo_without_pixels_is_rejected() {
    for (width, height) in [(0, 100), (100, 0), (0, 0)] {
        assert_eq!(
            Photo::from_rgba8(width, height, &[]),
            Err(PhotoError::Empty { width, height })
        );
    }
}

#[test]
fn byte_length_mismatch_reports_both_lengths() {
    assert_eq!(
        Photo::from_rgba8(2, 2, &[0; 15]),
        Err(PhotoError::InvalidSize {
            expected: 16,
            actual: 15
        })
    );
}

#[test]
fn premultiplied_lookup_widens_each_channel() {
    let photo = Photo::from_rgba8(2, 1, &[10, 20, 30, 255, 255, 255, 255, 128]).expect("photo");
    assert_eq!(
        photo.premultiplied16(0, 0),
        super::Premultiplied16 {
            r: 10 * 0x101,
            g: 20 * 0x101,
            b: 30 * 0x101,
            a: 0xffff
        }
    );
    let [r, g, b, a] = photo.image().pixels[4..8] else {
        unreachable!("two pixels")
    };
    assert_eq!(
        photo.premultiplied16(1, 0),
        super::Premultiplied16 {
            r: u16::from(r) * 0x101,
            g: u16::from(g) * 0x101,
            b: u16::from(b) * 0x101,
            a: u16::from(a) * 0x101
        }
    );
    assert_eq!(a, 128);
}
