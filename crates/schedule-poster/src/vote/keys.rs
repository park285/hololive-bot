use super::super::text::{fold, is_word, nfkc};

pub fn text_key(text: &str) -> Vec<char> {
    fold(&nfkc(text)).chars().filter(|&c| is_word(c)).collect()
}

pub fn clock_key(clock: Option<&str>) -> String {
    match clock {
        None => String::new(),
        Some(clock) if clock.len() == 4 => format!("0{clock}"),
        Some(clock) => clock.to_owned(),
    }
}
