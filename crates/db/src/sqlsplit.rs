mod control;
mod error;
mod lexer;
#[cfg(test)]
mod tests;

pub use error::{Construct, SplitError};

pub use control::{Segment, segments};
pub(crate) use lexer::is_space;
use lexer::{Kind, Lexer};

pub fn statements(sql: &str) -> Result<Vec<&str>, SplitError> {
    let mut statements = Vec::new();
    let mut start = 0;
    let mut has_code = false;
    for piece in Lexer::new(sql) {
        let piece = piece?;
        match piece.kind {
            Kind::Separator => {
                push_statement(&mut statements, &sql[start..piece.start], has_code);
                start = piece.end;
                has_code = false;
            }
            Kind::Space | Kind::Comment => {}
            _ => has_code = true,
        }
    }
    push_statement(&mut statements, &sql[start..], has_code);
    Ok(statements)
}

fn push_statement<'a>(statements: &mut Vec<&'a str>, text: &'a str, has_code: bool) {
    if has_code {
        statements.push(text.trim_matches(|c: char| c.is_ascii() && is_space(c as u8)));
    }
}
