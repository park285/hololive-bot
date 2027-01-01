pub(super) const MAX_VIDEO_TITLE_BYTES: usize = 500;

pub fn bounded_title(title: &str) -> String {
    title[..title.floor_char_boundary(MAX_VIDEO_TITLE_BYTES)].to_owned()
}
