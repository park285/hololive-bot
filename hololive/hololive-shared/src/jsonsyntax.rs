#[cfg(test)]
mod tests;

use std::borrow::Cow;
use std::collections::HashSet;
use std::fmt;

pub const MAX_DEPTH: usize = 128;
const INVALID: Invalid = Invalid;

type Parsed<T> = Result<T, Invalid>;
type Branch<'a, F> = fn(&mut Reader<'a, F>) -> Parsed<Node>;
type Member<'a> = (Cow<'a, str>, Node);

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Invalid;

impl fmt::Display for Invalid {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        formatter.write_str("invalid JSON")
    }
}

impl std::error::Error for Invalid {}

#[derive(Debug, PartialEq, Eq)]
pub enum Node {
    Null,
    Bool(bool),
    String(String),
    Number(String),
    Array(Vec<Self>),
    Object(Vec<(String, Self)>),
}

pub fn validate(text: &str) -> Result<(), Invalid> {
    read(text, false, |_| Some(String::new())).map(drop)
}

pub fn parse<F: Fn(&str) -> Option<String>>(text: &str, number: F) -> Result<Node, Invalid> {
    read(text, true, number)
}

fn read<F: Fn(&str) -> Option<String>>(text: &str, keep: bool, number: F) -> Parsed<Node> {
    let mut reader = Reader {
        text,
        bytes: text.as_bytes(),
        position: 0,
        depth: 0,
        keep,
        number,
    };
    let node = reader.value()?;
    reader.whitespace();
    if reader.position == reader.bytes.len() {
        Ok(node)
    } else {
        Err(INVALID)
    }
}

struct Reader<'a, F> {
    text: &'a str,
    bytes: &'a [u8],
    position: usize,
    depth: usize,
    keep: bool,
    number: F,
}

impl<'a, F: Fn(&str) -> Option<String>> Reader<'a, F> {
    fn peek(&self) -> Option<u8> {
        self.bytes.get(self.position).copied()
    }

    fn next(&mut self) -> Parsed<u8> {
        let byte = self.peek().ok_or(INVALID)?;
        self.position += 1;
        Ok(byte)
    }

    fn skip(&mut self, byte: u8) -> bool {
        let found = self.peek() == Some(byte);
        if found {
            self.position += 1;
        }
        found
    }

    fn expect(&mut self, byte: u8) -> Parsed<()> {
        if self.skip(byte) {
            Ok(())
        } else {
            Err(INVALID)
        }
    }

    fn whitespace(&mut self) {
        while let Some(b' ' | b'\t' | b'\n' | b'\r') = self.peek() {
            self.position += 1;
        }
    }

    fn value(&mut self) -> Parsed<Node> {
        self.whitespace();
        match self.peek().ok_or(INVALID)? {
            b'n' => self.literal("null", Node::Null),
            b't' => self.literal("true", Node::Bool(true)),
            b'f' => self.literal("false", Node::Bool(false)),
            b'"' => self.text_value(),
            b'[' => self.nested(Self::array),
            b'{' => self.nested(Self::object),
            b'-' | b'0'..=b'9' => self.number(),
            _ => Err(INVALID),
        }
    }

    fn literal(&mut self, word: &str, node: Node) -> Parsed<Node> {
        let rest = self.bytes.get(self.position..).ok_or(INVALID)?;
        if !rest.starts_with(word.as_bytes()) {
            return Err(INVALID);
        }
        self.position += word.len();
        Ok(node)
    }

    fn text_value(&mut self) -> Parsed<Node> {
        let text = self.string()?;
        Ok(if self.keep {
            Node::String(text.into_owned())
        } else {
            Node::Null
        })
    }

    fn nested(&mut self, read: Branch<'a, F>) -> Parsed<Node> {
        self.depth += 1;
        if self.depth > MAX_DEPTH {
            return Err(INVALID);
        }
        self.position += 1;
        let node = read(self)?;
        self.depth -= 1;
        Ok(node)
    }

    fn closed(&mut self, close: u8) -> bool {
        self.whitespace();
        self.skip(close)
    }

    fn separated(&mut self, close: u8) -> Parsed<bool> {
        self.whitespace();
        match self.next()? {
            b',' => Ok(false),
            byte if byte == close => Ok(true),
            _ => Err(INVALID),
        }
    }

    fn array(&mut self) -> Parsed<Node> {
        let mut items = Vec::new();
        if self.closed(b']') {
            return Ok(Node::Array(items));
        }
        loop {
            let item = self.value()?;
            if self.keep {
                items.push(item);
            }
            if self.separated(b']')? {
                return Ok(Node::Array(items));
            }
        }
    }

    fn object(&mut self) -> Parsed<Node> {
        let mut members = Vec::new();
        let mut names = HashSet::new();
        if self.closed(b'}') {
            return Ok(Node::Object(members));
        }
        loop {
            let (name, value) = self.member(&mut names)?;
            if self.keep {
                members.push((name.into_owned(), value));
            }
            if self.separated(b'}')? {
                return Ok(Node::Object(members));
            }
        }
    }

    fn member(&mut self, names: &mut HashSet<Cow<'a, str>>) -> Parsed<Member<'a>> {
        self.whitespace();
        if self.peek() != Some(b'"') {
            return Err(INVALID);
        }
        let name = self.string()?;
        if !names.insert(name.clone()) {
            return Err(INVALID);
        }
        self.whitespace();
        self.expect(b':')?;
        Ok((name, self.value()?))
    }

    fn digits(&mut self) -> usize {
        let start = self.position;
        while self.peek().is_some_and(|byte| byte.is_ascii_digit()) {
            self.position += 1;
        }
        self.position - start
    }

    fn number(&mut self) -> Parsed<Node> {
        let start = self.position;
        self.skip(b'-');
        if !self.skip(b'0') && self.digits() == 0 {
            return Err(INVALID);
        }
        if self.skip(b'.') && self.digits() == 0 {
            return Err(INVALID);
        }
        if self.skip(b'e') || self.skip(b'E') {
            if !self.skip(b'+') {
                self.skip(b'-');
            }
            if self.digits() == 0 {
                return Err(INVALID);
            }
        }
        if !self.keep {
            return Ok(Node::Null);
        }
        let lexeme = self.text.get(start..self.position).ok_or(INVALID)?;
        (self.number)(lexeme).map(Node::Number).ok_or(INVALID)
    }

    fn string(&mut self) -> Parsed<Cow<'a, str>> {
        self.position += 1;
        let start = self.position;
        loop {
            match self.next()? {
                b'"' => return self.slice(start, 1).map(Cow::Borrowed),
                b'\\' => return self.escaped(start).map(Cow::Owned),
                0x00..=0x1F => return Err(INVALID),
                _ => {}
            }
        }
    }

    fn escaped(&mut self, mut start: usize) -> Parsed<String> {
        let mut output = String::new();
        let mut byte = b'\\';
        loop {
            match byte {
                b'"' => break,
                b'\\' => {
                    output.push_str(self.slice(start, 1)?);
                    output.push(self.escape()?);
                    start = self.position;
                }
                0x00..=0x1F => return Err(INVALID),
                _ => {}
            }
            byte = self.next()?;
        }
        output.push_str(self.slice(start, 1)?);
        Ok(output)
    }

    fn slice(&self, start: usize, trailing: usize) -> Parsed<&'a str> {
        self.text
            .get(start..self.position - trailing)
            .ok_or(INVALID)
    }

    fn escape(&mut self) -> Parsed<char> {
        Ok(match self.next()? {
            b'"' => '"',
            b'\\' => '\\',
            b'/' => '/',
            b'b' => '\u{8}',
            b'f' => '\u{c}',
            b'n' => '\n',
            b'r' => '\r',
            b't' => '\t',
            b'u' => return self.unicode(),
            _ => return Err(INVALID),
        })
    }

    fn unicode(&mut self) -> Parsed<char> {
        let first = self.hex4()?;
        if (0xDC00..=0xDFFF).contains(&first) {
            return Err(INVALID);
        }
        if !(0xD800..=0xDBFF).contains(&first) {
            return char::from_u32(first).ok_or(INVALID);
        }
        self.expect(b'\\')?;
        self.expect(b'u')?;
        let second = self.hex4()?;
        if !(0xDC00..=0xDFFF).contains(&second) {
            return Err(INVALID);
        }
        char::from_u32(0x10000 + ((first - 0xD800) << 10) + (second - 0xDC00)).ok_or(INVALID)
    }

    fn hex4(&mut self) -> Parsed<u32> {
        let digits = self
            .bytes
            .get(self.position..self.position + 4)
            .ok_or(INVALID)?;
        let mut value = 0;
        for byte in digits {
            value = value * 16 + char::from(*byte).to_digit(16).ok_or(INVALID)?;
        }
        self.position += 4;
        Ok(value)
    }
}
