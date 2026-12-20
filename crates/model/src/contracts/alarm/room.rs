use thiserror::Error;

pub const MAX_ROOM_ID_LENGTH: usize = 100;
pub const MAX_ROOM_NAME_LENGTH: usize = 255;

#[derive(Clone, Copy, Debug, PartialEq, Eq, Error)]
pub enum RoomNameError {
    #[error("room id is required")]
    RoomIdRequired,
    #[error("room id exceeds 100 characters")]
    RoomIdTooLong,
    #[error("room name exceeds 255 characters")]
    RoomNameTooLong,
}

pub fn normalize_room_name<'a>(
    room_id: &'a str,
    room_name: &'a str,
) -> Result<(&'a str, &'a str), RoomNameError> {
    let room_id = room_id.trim();
    if room_id.is_empty() {
        return Err(RoomNameError::RoomIdRequired);
    }
    if room_id.chars().count() > MAX_ROOM_ID_LENGTH {
        return Err(RoomNameError::RoomIdTooLong);
    }
    let room_name = room_name.trim();
    if room_name.chars().count() > MAX_ROOM_NAME_LENGTH {
        return Err(RoomNameError::RoomNameTooLong);
    }
    Ok((room_id, room_name))
}
