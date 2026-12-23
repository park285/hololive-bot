#[cfg(test)]
mod tests;

use std::error::Error;

use hololive_db::postgres;

pub fn distinct_causes(error: &(dyn Error + 'static)) -> String {
    let mut text = error.to_string();
    let mut stated = error;
    while !stated.is::<postgres::Error>()
        && let Some(cause) = stated.source()
    {
        let cause_text = cause.to_string();
        if !ends_with_segment(&text, &cause_text) {
            text.push_str(": ");
            text.push_str(&cause_text);
        }
        stated = cause;
    }
    text
}

fn ends_with_segment(text: &str, segment: &str) -> bool {
    text.strip_suffix(segment)
        .is_some_and(|lead| lead.is_empty() || lead.ends_with(": "))
}
