use super::super::command::Command;

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Parsed {
    pub command: Command,
    pub raw_message: String,
}

pub(super) fn parsed(command: Command, raw: &str) -> Parsed {
    Parsed {
        command,
        raw_message: raw.to_owned(),
    }
}
