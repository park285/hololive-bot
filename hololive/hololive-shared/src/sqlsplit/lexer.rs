use super::{Construct, SplitError};

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) enum Kind {
    Separator,
    Space,
    Comment,
    Word,
    Literal,
    QuotedIdentifier,
    Punctuation,
}

#[derive(Clone, Copy, Debug)]
pub(super) struct Piece {
    pub(super) kind: Kind,
    pub(super) start: usize,
    pub(super) end: usize,
}

pub(super) const fn is_space(byte: u8) -> bool {
    matches!(byte, b' ' | b'\t' | b'\n' | b'\r' | 0x0b | 0x0c)
}

const fn is_ident_start(byte: u8) -> bool {
    byte.is_ascii_alphabetic() || byte == b'_' || byte >= 0x80
}

const fn is_tag_continue(byte: u8) -> bool {
    is_ident_start(byte) || byte.is_ascii_digit()
}

const fn is_ident_continue(byte: u8) -> bool {
    is_tag_continue(byte) || byte == b'$'
}

pub(super) struct Lexer<'a> {
    sql: &'a str,
    pos: usize,
}

impl<'a> Lexer<'a> {
    pub(super) const fn new(sql: &'a str) -> Self {
        Self { sql, pos: 0 }
    }

    const fn bytes(&self) -> &'a [u8] {
        self.sql.as_bytes()
    }

    fn peek(&self, offset: usize) -> Option<u8> {
        self.bytes().get(self.pos + offset).copied()
    }

    fn starts_with(&self, prefix: &[u8]) -> bool {
        self.bytes()[self.pos..].starts_with(prefix)
    }

    fn advance_while(&mut self, accept: fn(u8) -> bool) {
        while self.peek(0).is_some_and(accept) {
            self.pos += 1;
        }
    }

    fn scan(&mut self, byte: u8) -> Result<Kind, SplitError> {
        match byte {
            b';' => Ok(self.single(Kind::Separator)),
            b'-' if self.peek(1) == Some(b'-') => {
                self.line_comment();
                Ok(Kind::Comment)
            }
            b'/' if self.peek(1) == Some(b'*') => self.block_comment(),
            b'\'' => self.quoted(self.pos, Construct::StringLiteral, false),
            b'"' => self.quoted(self.pos, Construct::QuotedIdentifier, false),
            b'$' => self.dollar(),
            _ if is_space(byte) => {
                self.advance_while(is_space);
                Ok(Kind::Space)
            }
            _ if is_ident_continue(byte) => self.word(),
            _ => Ok(self.single(Kind::Punctuation)),
        }
    }

    const fn single(&mut self, kind: Kind) -> Kind {
        self.pos += 1;
        kind
    }

    fn line_comment(&mut self) {
        self.pos = memchr_newline(self.bytes(), self.pos);
    }

    fn block_comment(&mut self) -> Result<Kind, SplitError> {
        let start = self.pos;
        let mut depth = 0_usize;
        loop {
            if self.pos >= self.bytes().len() {
                return Err(unterminated(Construct::BlockComment, start));
            }
            if self.starts_with(b"/*") {
                depth += 1;
                self.pos += 2;
                continue;
            }
            if !self.starts_with(b"*/") {
                self.pos += 1;
                continue;
            }
            self.pos += 2;
            depth -= 1;
            if depth == 0 {
                return Ok(Kind::Comment);
            }
        }
    }

    fn quoted(
        &mut self,
        start: usize,
        construct: Construct,
        backslash_escapes: bool,
    ) -> Result<Kind, SplitError> {
        let quote = self.bytes()[self.pos];
        self.pos += 1;
        while let Some(byte) = self.peek(0) {
            self.pos += 1;
            let escaped = backslash_escapes && byte == b'\\';
            let doubled = byte == quote && self.peek(0) == Some(quote);
            if escaped || doubled {
                self.pos += 1;
            } else if byte == quote {
                return Ok(match construct {
                    Construct::QuotedIdentifier => Kind::QuotedIdentifier,
                    _ => Kind::Literal,
                });
            }
        }
        Err(unterminated(construct, start))
    }

    fn word(&mut self) -> Result<Kind, SplitError> {
        let start = self.pos;
        self.advance_while(is_ident_continue);
        let escape_prefix = self.pos - start == 1 && matches!(self.bytes()[start], b'E' | b'e');
        if escape_prefix && self.peek(0) == Some(b'\'') {
            return self.quoted(start, Construct::StringLiteral, true);
        }
        Ok(Kind::Word)
    }

    fn dollar(&mut self) -> Result<Kind, SplitError> {
        let start = self.pos;
        let Some(tag_len) = self.dollar_tag_len() else {
            return Ok(self.single(Kind::Punctuation));
        };
        let tag = &self.sql[start..start + tag_len];
        let body = start + tag_len;
        let close = self.sql[body..]
            .find(tag)
            .ok_or_else(|| unterminated(Construct::DollarQuote, start))?;
        self.pos = body + close + tag_len;
        Ok(Kind::Literal)
    }

    fn dollar_tag_len(&self) -> Option<usize> {
        let rest = &self.bytes()[self.pos + 1..];
        let first = *rest.first()?;
        if first == b'$' {
            return Some(2);
        }
        if !is_ident_start(first) {
            return None;
        }
        let name = rest
            .iter()
            .take_while(|byte| is_tag_continue(**byte))
            .count();
        (rest.get(name) == Some(&b'$')).then_some(name + 2)
    }
}

fn memchr_newline(bytes: &[u8], from: usize) -> usize {
    bytes[from..]
        .iter()
        .position(|byte| *byte == b'\n')
        .map_or(bytes.len(), |offset| from + offset)
}

const fn unterminated(construct: Construct, offset: usize) -> SplitError {
    SplitError::Unterminated { construct, offset }
}

impl Iterator for Lexer<'_> {
    type Item = Result<Piece, SplitError>;

    fn next(&mut self) -> Option<Self::Item> {
        let byte = self.peek(0)?;
        let start = self.pos;
        let scanned = self.scan(byte);
        if scanned.is_err() {
            self.pos = self.sql.len();
        }
        Some(scanned.map(|kind| Piece {
            kind,
            start,
            end: self.pos,
        }))
    }
}
