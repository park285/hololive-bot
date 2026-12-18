use hololive_render::{Photo, calendar, schedulecard};

#[path = "../src/calendar/tests/cases.rs"]
mod calendars;
#[path = "../src/schedulecard/tests/cases.rs"]
mod cards;
#[path = "../src/decode/tests/fixtures.rs"]
mod fixtures;

#[cfg(test)]
mod tests {
    use std::sync::Arc;

    use hololive_render::decode::{Format, decode};

    use super::{Photo, calendar, calendars, cards, fixtures, schedulecard};

    #[test]
    fn decoded_photos_match_borrowed_pixels_in_both_renderers() {
        let calendar = calendar::Renderer::new().expect("calendar fonts");
        let schedule = schedulecard::Renderer::new().expect("schedule fonts");
        let mut page = calendars::page(&calendars::find("prism-bday"));
        let mut card = cards::card(&cards::find("kyoko-3x4"));
        let mut render = |photo: Option<Photo>| {
            let shared = photo.clone().map(Arc::new);
            for member in page.entries.iter_mut().filter_map(|e| e.member.as_mut()) {
                member.photo.clone_from(&shared);
            }
            card.photo = photo;
            [
                calendar.render(&page).expect("calendar"),
                schedule.render(&card).expect("schedule"),
            ]
        };
        let empty = render(None);
        for (format, data) in [
            (Format::Jpeg, fixtures::jpeg_bytes(96, 128)),
            (
                Format::Png,
                fixtures::png_bytes(96, 128, Some(&fixtures::sample(96, 128))),
            ),
            (Format::Webp, fixtures::webp_bytes(96, 128)),
        ] {
            let rgba = decode(&data, format).expect("decode photo");
            let borrowed =
                Photo::from_rgba8(rgba.width, rgba.height, &rgba.pixels).expect("borrowed");
            let owned = Photo::try_from(rgba).expect("owned");
            let expected = render(Some(borrowed));
            let actual = render(Some(owned));
            for (i, name) in ["calendar", "schedule"].iter().enumerate() {
                assert!(
                    expected[i] != empty[i],
                    "{name} ignored the {format:?} photo"
                );
                assert!(
                    actual[i] == expected[i],
                    "{name} PNG differs for {format:?}"
                );
            }
        }
    }
}
