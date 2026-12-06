#[cfg(test)]
mod tests;

macro_rules! help_card {
    ($file:literal) => {
        include_bytes!(concat!(
            "../../hololive-api/internal/planes/bot/internal/render/assets/",
            $file
        ))
    };
}

pub const WIDTH: u32 = 1448;
pub const HEIGHT: u32 = 1086;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Card {
    Broadcast,
    MemberAlarm,
    AnniversaryMore,
}

impl Card {
    pub const ALL: [Self; 3] = [Self::Broadcast, Self::MemberAlarm, Self::AnniversaryMore];

    #[must_use]
    pub const fn id(self) -> &'static str {
        match self {
            Self::Broadcast => "broadcast",
            Self::MemberAlarm => "member-alarm",
            Self::AnniversaryMore => "anniversary-more",
        }
    }

    #[must_use]
    pub const fn png(self) -> &'static [u8] {
        match self {
            Self::Broadcast => help_card!("help-broadcast.png"),
            Self::MemberAlarm => help_card!("help-member-alarm.png"),
            Self::AnniversaryMore => help_card!("help-anniversary-more.png"),
        }
    }
}

#[must_use]
pub const fn images() -> [&'static [u8]; 3] {
    [
        Card::Broadcast.png(),
        Card::MemberAlarm.png(),
        Card::AnniversaryMore.png(),
    ]
}
