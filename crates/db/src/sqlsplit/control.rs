use super::error::SplitError;
use super::lexer::{Kind, Lexer};
use super::statements;

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Segment<'a> {
    pub transactional: bool,
    pub statements: Vec<&'a str>,
}

pub fn segments(sql: &str) -> Result<Vec<Segment<'_>>, SplitError> {
    let mut parser = SegmentParser::default();
    for statement in statements(sql)? {
        parser.add(statement)?;
    }
    parser.finish()
}

#[derive(Default)]
struct SegmentParser<'a> {
    segments: Vec<Segment<'a>>,
    pending: Vec<&'a str>,
    in_transaction: bool,
}

impl<'a> SegmentParser<'a> {
    fn add(&mut self, statement: &'a str) -> Result<(), SplitError> {
        match Control::classify(statement)? {
            Control::Begin if self.in_transaction => Err(SplitError::NestedBegin),
            Control::Begin => {
                self.flush(false);
                self.in_transaction = true;
                Ok(())
            }
            Control::Commit if !self.in_transaction => Err(SplitError::CommitWithoutBegin),
            Control::Commit => {
                self.flush(true);
                self.in_transaction = false;
                Ok(())
            }
            Control::Statement if self.in_transaction && mentions_concurrently(statement)? => {
                Err(SplitError::ConcurrentlyInBlock)
            }
            Control::Statement => {
                self.pending.push(statement);
                Ok(())
            }
        }
    }

    fn finish(mut self) -> Result<Vec<Segment<'a>>, SplitError> {
        if self.in_transaction {
            return Err(SplitError::MissingCommit);
        }
        self.flush(false);
        Ok(self.segments)
    }

    fn flush(&mut self, transactional: bool) {
        if self.pending.is_empty() {
            return;
        }
        let statements = std::mem::take(&mut self.pending);
        self.segments.push(Segment {
            transactional,
            statements,
        });
    }
}

const CONTROL_KEYWORDS: [&str; 9] = [
    "BEGIN",
    "START",
    "COMMIT",
    "END",
    "ROLLBACK",
    "SAVEPOINT",
    "RELEASE",
    "ABORT",
    "SET",
];

enum Control {
    Begin,
    Commit,
    Statement,
}

impl Control {
    fn classify(statement: &str) -> Result<Self, SplitError> {
        let mut tokens = Fields::tokens(statement);
        let Some(first) = tokens.next().transpose()? else {
            return Ok(Self::Statement);
        };
        if first.eq_ignore_ascii_case("PREPARE") {
            return Err(SplitError::TopLevelPrepare);
        }
        if !CONTROL_KEYWORDS
            .iter()
            .any(|known| first.eq_ignore_ascii_case(known))
        {
            return Ok(Self::Statement);
        }
        let mut words = vec![first.to_ascii_uppercase()];
        for token in tokens {
            words.push(token?.to_ascii_uppercase());
        }
        Self::from_words(&words, statement)
    }

    fn from_words(words: &[String], statement: &str) -> Result<Self, SplitError> {
        let rest: Vec<&str> = words[1..].iter().map(String::as_str).collect();
        match (words[0].as_str(), rest.as_slice()) {
            ("SET", ["CONSTRAINTS", "ALL", ..]) => Err(SplitError::ConstraintsAll),
            ("BEGIN", tail) => Self::bare(Self::Begin, tail, statement),
            ("START", ["TRANSACTION"]) => Ok(Self::Begin),
            ("START", ["TRANSACTION", ..]) => Err(unsupported_form(statement)),
            ("COMMIT" | "END", tail) => Self::bare(Self::Commit, tail, statement),
            (keyword @ ("ROLLBACK" | "SAVEPOINT" | "RELEASE" | "ABORT"), _) => {
                Err(SplitError::UnsupportedControl(keyword.to_owned()))
            }
            _ => Ok(Self::Statement),
        }
    }

    fn bare(control: Self, tail: &[&str], statement: &str) -> Result<Self, SplitError> {
        if matches!(tail, [] | ["WORK" | "TRANSACTION"]) {
            Ok(control)
        } else {
            Err(unsupported_form(statement))
        }
    }
}

fn unsupported_form(statement: &str) -> SplitError {
    let shown: Result<Vec<String>, SplitError> = Fields::merged(statement)
        .map(|field| field.map(str::to_ascii_uppercase))
        .collect();
    shown.map_or_else(
        |error| error,
        |fields| SplitError::UnsupportedControlForm(fields.join(" ")),
    )
}

fn mentions_concurrently(statement: &str) -> Result<bool, SplitError> {
    for piece in Lexer::new(statement) {
        let piece = piece?;
        if piece.kind == Kind::Word
            && statement[piece.start..piece.end].eq_ignore_ascii_case("CONCURRENTLY")
        {
            return Ok(true);
        }
    }
    Ok(false)
}

struct Fields<'a> {
    statement: &'a str,
    lexer: Lexer<'a>,
    merge: bool,
}

impl<'a> Fields<'a> {
    const fn tokens(statement: &'a str) -> Self {
        Self {
            statement,
            lexer: Lexer::new(statement),
            merge: false,
        }
    }

    const fn merged(statement: &'a str) -> Self {
        Self {
            statement,
            lexer: Lexer::new(statement),
            merge: true,
        }
    }
}

impl<'a> Iterator for Fields<'a> {
    type Item = Result<&'a str, SplitError>;

    fn next(&mut self) -> Option<Self::Item> {
        let statement = self.statement;
        let field = |(start, end): (usize, usize)| Ok(&statement[start..end]);
        let mut span: Option<(usize, usize)> = None;
        for piece in self.lexer.by_ref() {
            let piece = match piece {
                Ok(piece) => piece,
                Err(error) => return Some(Err(error)),
            };
            let separates = matches!(piece.kind, Kind::Space | Kind::Comment);
            if separates && span.is_some() {
                return span.map(field);
            }
            if separates {
                continue;
            }
            span = Some((span.map_or(piece.start, |(start, _)| start), piece.end));
            if !self.merge {
                return span.map(field);
            }
        }
        span.map(field)
    }
}
