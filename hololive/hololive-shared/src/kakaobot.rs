#[cfg(test)]
mod tests;

pub const ROOM_PREFIX: &str = "kakao:";
const DELIVERED_PREFIX: &str = "kakao-official:delivered:";
const ABSENT_PREFIX: &str = "kakao-official:absent:";

pub fn room_id(group_key: &str) -> String {
    format!("{ROOM_PREFIX}{group_key}")
}

pub fn is_room(room_id: &str) -> bool {
    room_id.starts_with(ROOM_PREFIX)
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Receipt {
    Delivered,
    BotNotInRoom,
}

impl Receipt {
    pub fn request_id(self, client_request_id: &str) -> String {
        let prefix = match self {
            Self::Delivered => DELIVERED_PREFIX,
            Self::BotNotInRoom => ABSENT_PREFIX,
        };
        format!("{prefix}{client_request_id}")
    }

    pub fn parse(request_id: &str) -> Option<Self> {
        if request_id.starts_with(DELIVERED_PREFIX) {
            Some(Self::Delivered)
        } else if request_id.starts_with(ABSENT_PREFIX) {
            Some(Self::BotNotInRoom)
        } else {
            None
        }
    }
}
