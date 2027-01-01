use super::title::normalize_spaces;

pub(super) const MAX_GUEST_CAST: usize = 8;

pub(super) const SAME_SLOT_WINDOW: time::Duration = time::Duration::minutes(5);

pub(super) const MAX_WITH_ITEMS: usize = 40;

pub(super) fn push_unique_with_ko(dest: &mut Vec<String>, guest: String) {
    if dest.len() >= MAX_WITH_ITEMS {
        return;
    }
    let key = normalize_spaces(&guest).to_lowercase();
    if key.is_empty()
        || dest
            .iter()
            .any(|existing| normalize_spaces(existing).to_lowercase() == key)
    {
        return;
    }
    dest.push(guest);
}
