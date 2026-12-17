mod alarm;
mod broadcast;
mod errorkey;
mod misc;
mod stream;
#[cfg(test)]
mod tests;
mod youtube;

use iris_client::webhook::Message;

use super::command::Command;

pub use errorkey::ErrorKey;

const DEFAULT_PREFIX: &str = "!";

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Parsed {
    pub command: Command,
    pub raw_message: String,
}

#[derive(Clone, Debug)]
pub struct Adapter {
    prefix: String,
}

type Parser = fn(&str, &[&str], &str) -> Option<Parsed>;

const PARSERS: [Parser; 11] = [
    stream::live,
    stream::upcoming,
    stream::schedule,
    stream::schedule_poster,
    broadcast::history,
    broadcast::time,
    alarm::parse,
    misc::event_grade,
    misc::help,
    misc::member_info,
    misc::calendar,
];

impl Adapter {
    pub fn new(prefix: &str) -> Self {
        Self {
            prefix: normalize_prefix(prefix).to_owned(),
        }
    }

    pub fn prefix(&self) -> &str {
        &self.prefix
    }

    pub fn parse_message(&self, message: &Message) -> Parsed {
        self.parse(&message.msg)
    }

    pub fn parse(&self, message: &str) -> Parsed {
        let text = trim_leading_space_and_zero_width(message).trim();
        self.command_text(text)
            .and_then(|command_text| parse_command(command_text, text))
            .unwrap_or_else(|| unknown(text))
    }

    pub fn parse_addressed(&self, message: &str) -> Parsed {
        let text = trim_leading_space_and_zero_width(message).trim();
        let command_text = text
            .strip_prefix(self.prefix.as_str())
            .map_or(text, str::trim);
        if command_text.is_empty() {
            return parsed(Command::Help, text);
        }
        parse_command(command_text, text).unwrap_or_else(|| unknown(text))
    }

    fn command_text<'a>(&self, text: &'a str) -> Option<&'a str> {
        let command = text.strip_prefix(self.prefix.as_str())?.trim();
        (!command.is_empty()).then_some(command)
    }
}

fn parse_command(command_text: &str, raw: &str) -> Option<Parsed> {
    let mut parts = command_text.split_whitespace();
    let command = normalize(parts.next()?);
    let mut args: Vec<&str> = parts.collect();
    let command = match alarm::expand_compact(&command) {
        Some(sub_command) => {
            args.insert(0, sub_command);
            alarm::CANONICAL.to_owned()
        }
        None => command,
    };
    PARSERS
        .iter()
        .find_map(|parser| parser(&command, &args, raw))
}

fn unknown(text: &str) -> Parsed {
    parsed(Command::Unknown, text)
}

fn parsed(command: Command, raw: &str) -> Parsed {
    Parsed {
        command,
        raw_message: raw.to_owned(),
    }
}

fn normalize_prefix(prefix: &str) -> &str {
    match prefix.trim() {
        "" => DEFAULT_PREFIX,
        trimmed => trimmed,
    }
}

fn trim_leading_space_and_zero_width(text: &str) -> &str {
    text.trim_start_matches(|ch: char| {
        ch.is_whitespace() || matches!(ch, '\u{200b}' | '\u{200c}' | '\u{200d}' | '\u{feff}')
    })
}

fn normalize(value: &str) -> String {
    value.trim().to_lowercase()
}

fn join(args: &[&str]) -> String {
    args.join(" ").trim().to_owned()
}

fn parse_int(token: &str) -> Option<i64> {
    token.parse().ok()
}

fn parse_positive(token: &str) -> Option<i64> {
    parse_int(token.trim()).filter(|value| *value > 0)
}
