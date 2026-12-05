use std::fmt::{self, Write as _};

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) enum Op {
    Or,
    And,
    Eq,
    Ne,
    Lt,
    Le,
    Gt,
    Ge,
    Add,
}

impl Op {
    const fn symbol(self) -> &'static str {
        match self {
            Self::Or => "or",
            Self::And => "and",
            Self::Eq => "==",
            Self::Ne => "!=",
            Self::Lt => "<",
            Self::Le => "<=",
            Self::Gt => ">",
            Self::Ge => ">=",
            Self::Add => "+",
        }
    }

    const fn precedence(self) -> u8 {
        match self {
            Self::Or => 1,
            Self::And => 2,
            Self::Eq | Self::Ne | Self::Lt | Self::Le | Self::Gt | Self::Ge => 4,
            Self::Add => 5,
        }
    }

    const fn associative(self) -> bool {
        matches!(self, Self::Or | Self::And | Self::Add)
    }
}

const NOT: u8 = 3;
const FILTER: u8 = 8;
const PRIMARY: u8 = 9;

#[derive(Clone, Debug, PartialEq, Eq)]
pub(super) enum Expr {
    Name(String),
    Attr(Box<Self>, String),
    Item(Box<Self>, Box<Self>),
    Slice(Box<Self>, Option<Box<Self>>, Option<Box<Self>>),
    Str(String),
    Int(i64),
    Bool(bool),
    Filter(Box<Self>, &'static str, Vec<Self>),
    Binary(Op, Box<Self>, Box<Self>),
    Not(Box<Self>),
}

impl Expr {
    pub(super) fn attr(self, name: impl Into<String>) -> Self {
        Self::Attr(Box::new(self), name.into())
    }

    pub(super) fn filter(self, name: &'static str, args: Vec<Self>) -> Self {
        Self::Filter(Box::new(self), name, args)
    }

    pub(super) fn binary(op: Op, left: Self, right: Self) -> Self {
        Self::Binary(op, Box::new(left), Box::new(right))
    }

    pub(super) const fn is_path(&self) -> bool {
        match self {
            Self::Name(_) => true,
            Self::Attr(base, _) => base.is_path(),
            _ => false,
        }
    }

    const fn precedence(&self) -> u8 {
        match self {
            Self::Binary(op, ..) => op.precedence(),
            Self::Not(_) => NOT,
            Self::Filter(..) => FILTER,
            Self::Int(value) if *value < 0 => NOT,
            _ => PRIMARY,
        }
    }

    fn operand(&self, f: &mut fmt::Formatter<'_>, min: u8) -> fmt::Result {
        if self.precedence() < min {
            write!(f, "({self})")
        } else {
            write!(f, "{self}")
        }
    }
}

impl fmt::Display for Expr {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Name(name) => f.write_str(name),
            Self::Attr(base, name) => {
                base.operand(f, PRIMARY)?;
                write!(f, ".{name}")
            }
            Self::Item(base, index) => {
                base.operand(f, PRIMARY)?;
                write!(f, "[{index}]")
            }
            Self::Slice(base, start, end) => slice(f, base, start.as_deref(), end.as_deref()),
            Self::Str(value) => quote(f, value),
            Self::Int(value) => write!(f, "{value}"),
            Self::Bool(value) => write!(f, "{value}"),
            Self::Filter(base, name, args) => filter(f, base, name, args),
            Self::Binary(op, left, right) => binary(f, *op, left, right),
            Self::Not(inner) => {
                f.write_str("not ")?;
                inner.operand(f, NOT + 1)
            }
        }
    }
}

fn slice(
    f: &mut fmt::Formatter<'_>,
    base: &Expr,
    start: Option<&Expr>,
    end: Option<&Expr>,
) -> fmt::Result {
    base.operand(f, PRIMARY)?;
    f.write_char('[')?;
    if let Some(start) = start {
        write!(f, "{start}")?;
    }
    f.write_char(':')?;
    if let Some(end) = end {
        write!(f, "{end}")?;
    }
    f.write_char(']')
}

fn filter(f: &mut fmt::Formatter<'_>, base: &Expr, name: &str, args: &[Expr]) -> fmt::Result {
    base.operand(f, FILTER)?;
    write!(f, "|{name}")?;
    if args.is_empty() {
        return Ok(());
    }
    f.write_char('(')?;
    for (index, arg) in args.iter().enumerate() {
        if index > 0 {
            f.write_str(", ")?;
        }
        write!(f, "{arg}")?;
    }
    f.write_char(')')
}

fn binary(f: &mut fmt::Formatter<'_>, op: Op, left: &Expr, right: &Expr) -> fmt::Result {
    let own = op.precedence();
    let left_min = if op.associative() && matches!(left, Expr::Binary(inner, ..) if *inner == op) {
        own
    } else {
        own + 1
    };
    left.operand(f, left_min)?;
    write!(f, " {} ", op.symbol())?;
    right.operand(f, own + 1)
}

fn quote(f: &mut fmt::Formatter<'_>, value: &str) -> fmt::Result {
    f.write_char('"')?;
    for ch in value.chars() {
        match ch {
            '"' => f.write_str("\\\"")?,
            '\\' => f.write_str("\\\\")?,
            '\n' => f.write_str("\\n")?,
            '\r' => f.write_str("\\r")?,
            '\t' => f.write_str("\\t")?,
            _ if invisible(ch) => escape_unicode(f, ch)?,
            _ => f.write_char(ch)?,
        }
    }
    f.write_char('"')
}

const fn invisible(ch: char) -> bool {
    ch.is_control()
        || matches!(
            ch,
            '\u{ad}' | '\u{200b}'..='\u{200f}' | '\u{2028}'..='\u{202e}' | '\u{2060}'..='\u{2064}' | '\u{feff}'
        )
}

fn escape_unicode(f: &mut fmt::Formatter<'_>, ch: char) -> fmt::Result {
    let mut units = [0_u16; 2];
    for unit in ch.encode_utf16(&mut units) {
        write!(f, "\\u{unit:04x}")?;
    }
    Ok(())
}
