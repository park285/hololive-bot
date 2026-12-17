use bytes::Bytes;
use hololive_bot_durability::durability::{
    Error, ImageDigest, ImageType, OfficialImageRepository, PublishedImage,
};
use hololive_shared::youtube::push_hex;

pub const IMAGE_PATH_PREFIX: &str = "/i/";

#[derive(Debug)]
pub struct ImageHost {
    images: OfficialImageRepository,
    base_url: String,
}

impl ImageHost {
    pub fn new(images: OfficialImageRepository, base_url: &str) -> Self {
        Self {
            images,
            base_url: base_url.trim().trim_end_matches('/').to_owned(),
        }
    }

    pub async fn publish(&self, bytes: Bytes) -> Result<String, Error> {
        let published = self.images.put(bytes).await?;
        Ok(image_url(&self.base_url, published))
    }

    pub fn page_url(&self, path: &str) -> String {
        format!("{}{path}", self.base_url)
    }
}

pub fn image_url(base_url: &str, image: PublishedImage) -> String {
    let mut url = String::with_capacity(base_url.len() + IMAGE_PATH_PREFIX.len() + 69);
    url.push_str(base_url);
    url.push_str(IMAGE_PATH_PREFIX);
    push_hex(&mut url, &image.digest);
    url.push('.');
    url.push_str(image.kind.extension());
    url
}

pub fn parse_image_path(path: &str) -> Option<(ImageDigest, ImageType)> {
    let (hex, extension) = path.strip_prefix(IMAGE_PATH_PREFIX)?.split_once('.')?;
    let kind = ImageType::from_extension(extension)?;
    if hex.len() != 64 {
        return None;
    }
    let mut digest = [0_u8; 32];
    let (pairs, _) = hex.as_bytes().as_chunks::<2>();
    for (byte, [high, low]) in digest.iter_mut().zip(pairs) {
        *byte = (lower_hex(*high)? << 4) | lower_hex(*low)?;
    }
    Some((digest, kind))
}

const fn lower_hex(digit: u8) -> Option<u8> {
    match digit {
        b'0'..=b'9' => Some(digit - b'0'),
        b'a'..=b'f' => Some(digit - b'a' + 10),
        _ => None,
    }
}
