use std::collections::BTreeSet;

use super::emit::snake_case;
use super::{ConvertError, Problem, error};

const GO_SPACE: [char; 4] = [' ', '\t', '\r', '\n'];

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub(super) struct Marks {
    pub left: bool,
    pub right: bool,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub(super) enum Token {
    Dot,
    Field(String),
    Variable(String),
    Ident(String),
    Str(String),
    Int(i64),
    Open,
    Close,
    Pipe,
    Declare,
    Assign,
    Comma,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub(super) struct Spanned {
    pub token: Token,
    pub spaced: bool,
    pub offset: usize,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub(super) struct Action {
    pub offset: usize,
    pub marks: Marks,
    pub tokens: Vec<Spanned>,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub(super) enum Item {
    Text(String),
    Action(Action),
    Comment(Marks),
}

pub(super) fn lex(source: &str) -> Result<Vec<Item>, ConvertError> {
    let mut items = Vec::new();
    let mut rest = 0;
    while let Some(found) = source[rest..].find("{{") {
        let start = rest + found;
        if start > rest {
            items.push(Item::Text(source[rest..start].to_owned()));
        }
        let (item, end) = action(source, start)?;
        items.push(item);
        rest = end;
    }
    if rest < source.len() {
        items.push(Item::Text(source[rest..].to_owned()));
    }
    Ok(items)
}

fn action(source: &str, start: usize) -> Result<(Item, usize), ConvertError> {
    let mut pos = start + 2;
    let left = source[pos..].starts_with('-') && source[pos + 1..].starts_with(GO_SPACE);
    if left {
        pos += 2;
    }
    if source[pos..].starts_with("/*") {
        return comment(source, start, pos, left);
    }
    tokens(source, start, pos, left)
}

fn comment(
    source: &str,
    start: usize,
    pos: usize,
    left: bool,
) -> Result<(Item, usize), ConvertError> {
    let close = source[pos..]
        .find("*/")
        .ok_or_else(|| error(start, Problem::UnclosedComment))?;
    let after = pos + close + 2;
    let tail = &source[after..];
    let right = tail.starts_with(GO_SPACE) && tail[1..].starts_with("-}}");
    let end = if right {
        after + 4
    } else if tail.starts_with("}}") {
        after + 2
    } else {
        return Err(error(start, Problem::UnclosedComment));
    };
    Ok((Item::Comment(Marks { left, right }), end))
}

fn tokens(
    source: &str,
    start: usize,
    mut pos: usize,
    left: bool,
) -> Result<(Item, usize), ConvertError> {
    let mut out = Vec::new();
    let finish = |tokens, right| {
        Item::Action(Action {
            offset: start,
            marks: Marks { left, right },
            tokens,
        })
    };
    loop {
        let skipped = source[pos..].len() - source[pos..].trim_start_matches(GO_SPACE).len();
        pos += skipped;
        let spaced = skipped > 0 || out.is_empty();
        let rest = &source[pos..];
        if rest.starts_with("-}}") && skipped > 0 {
            return Ok((finish(out, true), pos + 3));
        }
        if rest.starts_with("}}") {
            return Ok((finish(out, false), pos + 2));
        }
        if rest.is_empty() {
            return Err(error(start, Problem::UnclosedAction));
        }
        let (token, next) = token(source, pos)?;
        out.push(Spanned {
            token,
            spaced,
            offset: pos,
        });
        pos = next;
    }
}

fn token(source: &str, pos: usize) -> Result<(Token, usize), ConvertError> {
    let rest = &source[pos..];
    let Some(first) = rest.chars().next() else {
        return Err(error(pos, Problem::UnclosedAction));
    };
    let next = rest.chars().nth(1);
    match first {
        '.' if next.is_some_and(ident_start) => {
            let (name, end) = ident(source, pos + 1);
            Ok((Token::Field(name), end))
        }
        '.' => Ok((Token::Dot, pos + 1)),
        '$' => {
            let (name, end) = ident(source, pos + 1);
            Ok((Token::Variable(name), end))
        }
        '"' => interpreted(source, pos),
        '`' => raw(source, pos),
        '(' => Ok((Token::Open, pos + 1)),
        ')' => Ok((Token::Close, pos + 1)),
        '|' => Ok((Token::Pipe, pos + 1)),
        ',' => Ok((Token::Comma, pos + 1)),
        ':' if next == Some('=') => Ok((Token::Declare, pos + 2)),
        '=' => Ok((Token::Assign, pos + 1)),
        _ => word(source, pos, first, next),
    }
}

fn word(
    source: &str,
    pos: usize,
    first: char,
    next: Option<char>,
) -> Result<(Token, usize), ConvertError> {
    let signed = matches!(first, '-' | '+') && next.is_some_and(|ch| ch.is_ascii_digit());
    if first.is_ascii_digit() || signed {
        return number(source, pos);
    }
    if ident_start(first) {
        let (name, end) = ident(source, pos);
        return Ok((Token::Ident(name), end));
    }
    Err(error(pos, Problem::UnexpectedChar(first)))
}

fn ident_start(ch: char) -> bool {
    ch == '_' || ch.is_alphabetic()
}

fn ident(source: &str, pos: usize) -> (String, usize) {
    let rest = &source[pos..];
    let len = rest
        .find(|ch: char| ch != '_' && !ch.is_alphanumeric())
        .unwrap_or(rest.len());
    (rest[..len].to_owned(), pos + len)
}

fn number(source: &str, pos: usize) -> Result<(Token, usize), ConvertError> {
    let rest = &source[pos..];
    let len = rest[1..]
        .find(|ch: char| !(ch.is_alphanumeric() || ch == '_' || ch == '.'))
        .map_or(rest.len(), |len| len + 1);
    let text = &rest[..len];
    let value = text
        .parse::<i64>()
        .map_err(|_| error(pos, Problem::BadNumber(text.to_owned())))?;
    Ok((Token::Int(value), pos + len))
}

fn raw(source: &str, pos: usize) -> Result<(Token, usize), ConvertError> {
    let body = &source[pos + 1..];
    let close = body
        .find('`')
        .ok_or_else(|| error(pos, Problem::UnterminatedString))?;
    Ok((Token::Str(body[..close].to_owned()), pos + close + 2))
}

fn interpreted(source: &str, pos: usize) -> Result<(Token, usize), ConvertError> {
    let mut value = String::new();
    let mut chars = source[pos + 1..].char_indices();
    while let Some((index, ch)) = chars.next() {
        match ch {
            '"' => return Ok((Token::Str(value), pos + index + 2)),
            '\\' => value.push(escape(&mut chars).ok_or_else(|| error(pos, Problem::BadEscape))?),
            '\n' => break,
            _ => value.push(ch),
        }
    }
    Err(error(pos, Problem::UnterminatedString))
}

fn escape(chars: &mut std::str::CharIndices<'_>) -> Option<char> {
    let (_, kind) = chars.next()?;
    let simple = match kind {
        'a' => '\u{7}',
        'b' => '\u{8}',
        'f' => '\u{c}',
        'n' => '\n',
        'r' => '\r',
        't' => '\t',
        'v' => '\u{b}',
        '\\' => '\\',
        '"' => '"',
        'x' => return hex(chars, 2).filter(char::is_ascii),
        'u' => return hex(chars, 4),
        'U' => return hex(chars, 8),
        _ => return None,
    };
    Some(simple)
}

fn hex(chars: &mut std::str::CharIndices<'_>, digits: usize) -> Option<char> {
    let mut code = 0;
    for _ in 0..digits {
        code = code * 16 + chars.next()?.1.to_digit(16)?;
    }
    char::from_u32(code)
}

pub(super) fn field_names(items: &[Item]) -> Result<BTreeSet<String>, ConvertError> {
    let mut names = BTreeSet::new();
    for spanned in items.iter().flat_map(|item| match item {
        Item::Action(action) => action.tokens.as_slice(),
        Item::Text(_) | Item::Comment(_) => &[],
    }) {
        if let Token::Field(name) = &spanned.token {
            names.insert(snake_case(name, spanned.offset)?);
        }
    }
    Ok(names)
}

pub(super) fn plan(mut items: Vec<Item>) -> Vec<Item> {
    for index in 0..items.len() {
        let before = index
            .checked_sub(1)
            .and_then(|at| items.get(at))
            .map(trim_after);
        let after = items.get(index + 1).map(trim_before);
        let Some(Item::Text(text)) = items.get_mut(index) else {
            continue;
        };
        let decision = decide(
            text,
            before.unwrap_or(Trim::None),
            after.unwrap_or(Trim::None),
        );
        *text = decision.text;
        if decision.drop_left {
            clear_right(&mut items[index - 1]);
        }
        if decision.drop_right {
            clear_left(&mut items[index + 1]);
        }
    }
    items.retain(|item| !matches!(item, Item::Text(text) if text.is_empty()));
    items
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum Trim {
    None,
    Marker,
    Forced,
}

const fn trim_after(item: &Item) -> Trim {
    match item {
        Item::Action(action) if action.marks.right => Trim::Marker,
        Item::Comment(marks) if marks.right => Trim::Forced,
        _ => Trim::None,
    }
}

const fn trim_before(item: &Item) -> Trim {
    match item {
        Item::Action(action) if action.marks.left => Trim::Marker,
        Item::Comment(marks) if marks.left => Trim::Forced,
        _ => Trim::None,
    }
}

const fn clear_right(item: &mut Item) {
    if let Item::Action(action) = item {
        action.marks.right = false;
    }
}

const fn clear_left(item: &mut Item) {
    if let Item::Action(action) = item {
        action.marks.left = false;
    }
}

struct Decision {
    text: String,
    drop_left: bool,
    drop_right: bool,
}

fn decide(text: &str, before: Trim, after: Trim) -> Decision {
    let mut trimmed = text;
    if before != Trim::None {
        trimmed = trimmed.trim_start_matches(GO_SPACE);
    }
    if after != Trim::None {
        trimmed = trimmed.trim_end_matches(GO_SPACE);
    }
    let raw = needs_raw(trimmed);
    let pre_left = before == Trim::Forced
        || (before == Trim::Marker && (raw || trimmed.starts_with(char::is_whitespace)));
    let pre_right = after == Trim::Forced
        || (after == Trim::Marker && (raw || trimmed.ends_with(char::is_whitespace)));
    let mut kept = text;
    if pre_left {
        kept = kept.trim_start_matches(GO_SPACE);
    }
    if pre_right {
        kept = kept.trim_end_matches(GO_SPACE);
    }
    Decision {
        text: kept.to_owned(),
        drop_left: pre_left && before == Trim::Marker,
        drop_right: pre_right && after == Trim::Marker,
    }
}

pub(super) fn needs_raw(text: &str) -> bool {
    text.contains("{{") || text.contains("{%") || text.contains("{#") || text.ends_with('{')
}
