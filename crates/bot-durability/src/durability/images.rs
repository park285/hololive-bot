use bytes::Bytes;
use hololive_shared::sha256::sha256;
use sqlitedb::rusqlite::{OptionalExtension, params};

use super::error::{Error, Invalid, Operation, TxError};
use super::{connection::Store, sql};

const RETENTION_MS: i64 = 7 * 24 * 60 * 60 * 1_000;

pub type ImageDigest = [u8; 32];

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum ImageType {
    Png,
    Jpeg,
    Gif,
    Webp,
}

impl ImageType {
    pub fn sniff(bytes: &[u8]) -> Option<Self> {
        if bytes.starts_with(b"\x89PNG\r\n\x1a\n") {
            Some(Self::Png)
        } else if bytes.starts_with(&[0xff, 0xd8, 0xff]) {
            Some(Self::Jpeg)
        } else if bytes.starts_with(b"GIF87a") || bytes.starts_with(b"GIF89a") {
            Some(Self::Gif)
        } else if bytes.len() >= 12 && bytes.starts_with(b"RIFF") && &bytes[8..12] == b"WEBP" {
            Some(Self::Webp)
        } else {
            None
        }
    }

    pub const fn content_type(self) -> &'static str {
        match self {
            Self::Png => "image/png",
            Self::Jpeg => "image/jpeg",
            Self::Gif => "image/gif",
            Self::Webp => "image/webp",
        }
    }

    pub const fn extension(self) -> &'static str {
        match self {
            Self::Png => "png",
            Self::Jpeg => "jpg",
            Self::Gif => "gif",
            Self::Webp => "webp",
        }
    }

    pub fn from_extension(extension: &str) -> Option<Self> {
        [Self::Png, Self::Jpeg, Self::Gif, Self::Webp]
            .into_iter()
            .find(|kind| kind.extension() == extension)
    }

    fn from_content_type(content_type: &str) -> Option<Self> {
        [Self::Png, Self::Jpeg, Self::Gif, Self::Webp]
            .into_iter()
            .find(|kind| kind.content_type() == content_type)
    }
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct StoredImage {
    pub kind: ImageType,
    pub bytes: Bytes,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct PublishedImage {
    pub kind: ImageType,
    pub digest: ImageDigest,
}

#[derive(Clone, Debug)]
pub struct OfficialImageRepository {
    store: Store,
}

impl OfficialImageRepository {
    pub const fn new(store: Store) -> Self {
        Self { store }
    }

    pub async fn put(&self, bytes: Bytes) -> Result<PublishedImage, Error> {
        let kind = ImageType::sniff(&bytes).ok_or(Invalid::UnsupportedImage)?;
        let digest = sha256(&bytes);
        self.store
            .write(move |tx, now| {
                tx.execute(
                    sql::OFFICIAL_IMAGE_PUT,
                    params![digest.as_slice(), kind.content_type(), bytes.as_ref(), now],
                )?;
                tx.execute(sql::OFFICIAL_IMAGE_PRUNE, [now - RETENTION_MS])?;
                Ok::<_, TxError>(())
            })
            .await
            .map_err(|source| Error::write(Operation::StoreImage, None, source))?;
        Ok(PublishedImage { kind, digest })
    }

    pub async fn get(&self, digest: ImageDigest) -> Result<Option<StoredImage>, Error> {
        let row = self
            .store
            .read(move |connection, now| {
                connection
                    .prepare_cached(sql::OFFICIAL_IMAGE_GET)?
                    .query_row(params![digest.as_slice(), now - RETENTION_MS], |row| {
                        Ok((row.get::<_, String>(0)?, row.get::<_, Vec<u8>>(1)?))
                    })
                    .optional()
            })
            .await
            .map_err(|source| Error::read(Operation::LoadImage, None, source))?;
        Ok(row.and_then(|(content_type, bytes)| {
            ImageType::from_content_type(&content_type).map(|kind| StoredImage {
                kind,
                bytes: Bytes::from(bytes),
            })
        }))
    }
}
