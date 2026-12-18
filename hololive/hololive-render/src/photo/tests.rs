use super::{Photo, Rgba8};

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
