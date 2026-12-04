use std::collections::HashMap;
use std::fmt;

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum ManifestError {
    Malformed {
        line: usize,
        text: String,
    },
    OrderNotDecimal {
        line: usize,
        order: String,
    },
    InvalidName {
        line: usize,
        name: String,
    },
    DuplicateOrder {
        line: usize,
        order: String,
        first: usize,
    },
    DuplicateName {
        line: usize,
        name: String,
        first: usize,
    },
    NotAscending {
        line: usize,
        order: String,
        previous: String,
    },
    Empty,
}

impl fmt::Display for ManifestError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Malformed { line, text } => write!(
                f,
                "manifest line {line}: malformed {text:?} (want \"NNN filename.sql\")"
            ),
            Self::OrderNotDecimal { line, order } => write!(
                f,
                "manifest line {line}: order {order:?} must contain only decimal digits"
            ),
            Self::InvalidName { line, name } => write!(
                f,
                "manifest line {line}: migration {name:?} must be a single .sql filename"
            ),
            Self::DuplicateOrder { line, order, first } => write!(
                f,
                "manifest line {line}: duplicate order {order:?} (first seen at line {first})"
            ),
            Self::DuplicateName { line, name, first } => write!(
                f,
                "manifest line {line}: duplicate filename {name:?} (first seen at line {first})"
            ),
            Self::NotAscending {
                line,
                order,
                previous,
            } => write!(
                f,
                "manifest line {line}: order {order:?} must be greater than previous order {previous:?}"
            ),
            Self::Empty => f.write_str("manifest has no entries"),
        }
    }
}

impl std::error::Error for ManifestError {}

#[derive(Default)]
struct Seen<'a> {
    orders: HashMap<&'a str, usize>,
    names: HashMap<&'a str, usize>,
    previous: Option<&'a str>,
}

impl<'a> Seen<'a> {
    fn admit(&mut self, line: usize, order: &'a str, name: &'a str) -> Result<(), ManifestError> {
        if let Some(&first) = self.orders.get(order) {
            return Err(ManifestError::DuplicateOrder {
                line,
                order: order.to_owned(),
                first,
            });
        }
        if let Some(&first) = self.names.get(name) {
            return Err(ManifestError::DuplicateName {
                line,
                name: name.to_owned(),
                first,
            });
        }
        if let Some(previous) = self.previous.filter(|previous| !ascends(previous, order)) {
            return Err(ManifestError::NotAscending {
                line,
                order: order.to_owned(),
                previous: previous.to_owned(),
            });
        }
        self.orders.insert(order, line);
        self.names.insert(name, line);
        self.previous = Some(order);
        Ok(())
    }
}

pub fn parse_manifest(text: &str) -> Result<Vec<String>, ManifestError> {
    let mut seen = Seen::default();
    let mut names = Vec::new();
    for (index, raw) in text.lines().enumerate() {
        let line = index + 1;
        let entry = raw.trim();
        if entry.is_empty() || entry.starts_with('#') {
            continue;
        }
        let (order, name) = split_entry(line, entry)?;
        seen.admit(line, order, name)?;
        names.push(name.to_owned());
    }
    if names.is_empty() {
        return Err(ManifestError::Empty);
    }
    Ok(names)
}

fn split_entry(line: usize, entry: &str) -> Result<(&str, &str), ManifestError> {
    let mut fields = entry.split_whitespace();
    let (Some(order), Some(name), None) = (fields.next(), fields.next(), fields.next()) else {
        return Err(ManifestError::Malformed {
            line,
            text: entry.to_owned(),
        });
    };
    if order.is_empty() || !order.bytes().all(|byte| byte.is_ascii_digit()) {
        return Err(ManifestError::OrderNotDecimal {
            line,
            order: order.to_owned(),
        });
    }
    if name.contains('/') || name.strip_suffix(".sql").is_none() {
        return Err(ManifestError::InvalidName {
            line,
            name: name.to_owned(),
        });
    }
    Ok((order, name))
}

fn ascends(previous: &str, current: &str) -> bool {
    let previous = previous.trim_start_matches('0');
    let current = current.trim_start_matches('0');
    (previous.len(), previous) < (current.len(), current)
}
