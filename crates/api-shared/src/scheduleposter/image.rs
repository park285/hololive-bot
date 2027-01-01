use hololive_db::postgres::Querier;

use super::pg::Columns;
use super::sql::{IMAGE, SAVE_IMAGE};
use super::types::{Image, ImageType};
use super::{
    connection::Store,
    error::{Error, db},
};

const PNG: &[u8] = b"\x89PNG\r\n\x1a\n";

fn detect(data: &[u8]) -> Option<ImageType> {
    if data.starts_with(b"\xff\xd8\xff") {
        return Some(ImageType::Jpeg);
    }
    if data.starts_with(PNG) {
        return Some(ImageType::Png);
    }
    (data.len() >= 14 && data.starts_with(b"RIFF") && data[8..14] == *b"WEBPVP")
        .then_some(ImageType::Webp)
}

pub fn sniff_image(data: Vec<u8>) -> Result<Image, Error> {
    let mime = detect(&data).ok_or(Error::UnsupportedImage)?;
    Ok(Image { mime, data })
}

impl Store {
    pub async fn image(&self, id: i64) -> Result<Option<Image>, Error> {
        const ACTION: &str = "load schedule poster image";
        let row = self
            .lease()
            .await?
            .query_opt(&IMAGE, &[&id])
            .await
            .map_err(db(ACTION))?
            .ok_or(Error::NotFound)?;
        let columns = Columns::new(&row, ACTION);
        let Some(mime) = columns.get::<Option<String>>(0)? else {
            return Ok(None);
        };
        let mime = mime.parse().map_err(|_| Error::Corrupt {
            what: ACTION,
            value: mime,
        })?;
        Ok(Some(Image {
            mime,
            data: columns.get(1)?,
        }))
    }

    pub async fn save_image(&self, id: i64, image: &Image) -> Result<(), Error> {
        self.lease()
            .await?
            .execute(&SAVE_IMAGE, &[&id, &image.data, &image.mime.into_str()])
            .await
            .map_err(db("save schedule poster image"))?;
        Ok(())
    }
}
