use std::fmt;

mod emit;
mod expr;
mod functions;
mod lex;
mod parse;
#[cfg(test)]
mod tests;

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ConvertError {
    pub offset: usize,
    pub problem: Problem,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Problem {
    UnclosedAction,
    UnclosedComment,
    UnterminatedString,
    BadEscape,
    BadNumber(String),
    UnexpectedChar(char),
    UnexpectedToken(String),
    MissingOperand,
    UnclosedBlock(&'static str),
    UnexpectedKeyword(String),
    UnsupportedAction(String),
    UnsupportedFunction(String),
    UnsupportedPrintf(String),
    Arity { function: String, found: usize },
    UndefinedVariable(String),
    DotAtRoot,
    OuterRangeIndex(String),
    AssignToRangeVariable(String),
    ReservedName(String),
    RawEndInText,
}

impl fmt::Display for Problem {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::UnclosedAction => f.write_str("unclosed action"),
            Self::UnclosedComment => f.write_str("unclosed comment"),
            Self::UnterminatedString => f.write_str("unterminated string"),
            Self::BadEscape => f.write_str("unsupported escape sequence"),
            Self::BadNumber(text) => write!(f, "unsupported number {text}"),
            Self::UnexpectedChar(ch) => write!(f, "unexpected character {ch:?}"),
            Self::UnexpectedToken(token) => write!(f, "unexpected {token}"),
            Self::MissingOperand => f.write_str("missing operand"),
            Self::UnclosedBlock(block) => write!(f, "unclosed {block}"),
            Self::UnexpectedKeyword(word) => write!(f, "unexpected {word}"),
            Self::UnsupportedAction(word) => write!(f, "unsupported action {word}"),
            Self::UnsupportedFunction(name) => write!(f, "unsupported function {name}"),
            Self::UnsupportedPrintf(format) => write!(f, "unsupported printf format {format:?}"),
            Self::Arity { function, found } => {
                write!(f, "{function} does not take {found} arguments")
            }
            Self::UndefinedVariable(name) => write!(f, "undefined variable ${name}"),
            Self::DotAtRoot => f.write_str("the whole root context cannot be rendered"),
            Self::OuterRangeIndex(name) => {
                write!(f, "range index ${name} is used inside a nested range")
            }
            Self::AssignToRangeVariable(name) => {
                write!(f, "range variable ${name} cannot be reassigned")
            }
            Self::ReservedName(name) => write!(f, "{name} is a reserved minijinja name"),
            Self::RawEndInText => f.write_str("text contains endraw"),
        }
    }
}

impl fmt::Display for ConvertError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(
            f,
            "convert template at byte {}: {}",
            self.offset, self.problem
        )
    }
}

impl std::error::Error for ConvertError {}

const fn error(offset: usize, problem: Problem) -> ConvertError {
    ConvertError { offset, problem }
}

pub fn convert(go_template: &str) -> Result<String, ConvertError> {
    let items = lex::lex(go_template)?;
    let fields = lex::field_names(&items)?;
    let nodes = parse::parse(lex::plan(items))?;
    emit::emit(&nodes, fields)
}
