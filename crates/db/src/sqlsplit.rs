mod control;
mod lexer;
#[cfg(test)]
mod tests;

use std::fmt;

pub use control::{Segment, segments};
pub(crate) use lexer::is_space;
use lexer::{Kind, Lexer};

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Construct {
    BlockComment,
    StringLiteral,
    QuotedIdentifier,
    DollarQuote,
}

impl fmt::Display for Construct {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(match self {
            Self::BlockComment => "block comment",
            Self::StringLiteral => "string literal",
            Self::QuotedIdentifier => "quoted identifier",
            Self::DollarQuote => "dollar-quoted string",
        })
    }
}

#[derive(Clone, Debug, PartialEq, Eq, thiserror::Error)]
pub enum SplitError {
    #[error("unterminated {construct} starting at byte {offset}")]
    Unterminated { construct: Construct, offset: usize },
    #[error("nested BEGIN inside a BEGIN/COMMIT block")]
    NestedBegin,
    #[error("COMMIT without a matching top-level BEGIN")]
    CommitWithoutBegin,
    #[error("top-level BEGIN without a matching COMMIT")]
    MissingCommit,
    #[error("CONCURRENTLY statement inside a BEGIN/COMMIT block")]
    ConcurrentlyInBlock,
    #[error("top-level PREPARE is not supported in a migration")]
    TopLevelPrepare,
    #[error("name the constraint instead of changing transaction-wide constraint timing")]
    ConstraintsAll,
    #[error("unsupported top-level transaction control statement {0:?}")]
    UnsupportedControl(String),
    #[error(
        "unsupported transaction control statement {0:?} (only bare BEGIN/COMMIT forms are replayable)"
    )]
    UnsupportedControlForm(String),
}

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
