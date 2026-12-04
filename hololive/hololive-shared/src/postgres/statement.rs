use std::borrow::Cow;
use std::fmt;

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Statement(Cow<'static, str>);

impl Statement {
    pub const fn asset(sql: &'static str) -> Self {
        let sql = sql.trim_ascii();
        assert!(!sql.is_empty(), "empty SQL asset");
        assert!(
            !has_placeholder(sql.as_bytes()),
            "unresolved placeholder in SQL asset"
        );
        Self(Cow::Borrowed(sql))
    }

    pub fn sql(&self) -> &str {
        &self.0
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Template(Cow<'static, str>);

impl Template {
    pub const fn asset(sql: &'static str) -> Self {
        let sql = sql.trim_ascii();
        assert!(!sql.is_empty(), "empty SQL asset");
        Self(Cow::Borrowed(sql))
    }

    pub fn sql(&self) -> &str {
        &self.0
    }

    #[must_use]
    pub fn with(&self, placeholder: &str, fragment: &impl Fragment) -> Self {
        self.replace(placeholder, fragment.text())
    }

    pub fn fill(&self, placeholder: &str, fragment: &impl Fragment) -> Statement {
        assert!(
            !has_placeholder(self.0.replace(placeholder, "").as_bytes()),
            "unresolved placeholder in SQL template"
        );
        Statement(Cow::Owned(
            self.replace(placeholder, fragment.text()).0.into_owned(),
        ))
    }

    #[must_use]
    pub fn with_token(&self, placeholder: &str, token: &'static str) -> Self {
        assert!(!token.is_empty(), "empty token for {placeholder}");
        self.replace(placeholder, token)
    }

    pub fn with_positional(&self, values: &[&dyn Fragment]) -> Statement {
        assert!(
            !has_placeholder(self.0.as_bytes()),
            "named placeholder in positional SQL template"
        );
        let capacity = self.0.len() + values.iter().map(|value| value.text().len()).sum::<usize>();
        let mut filled = String::with_capacity(capacity);
        let mut values = values.iter();
        let mut rest: &str = &self.0;
        while let Some(index) = rest.find('%') {
            let (head, verb) = rest.split_at(index);
            filled.push_str(head);
            match verb.as_bytes().get(1) {
                Some(b'%') => filled.push('%'),
                Some(b's' | b'd') => filled.push_str(
                    values
                        .next()
                        .expect("SQL template has more verbs than values")
                        .text(),
                ),
                _ => panic!("unsupported verb in SQL template"),
            }
            rest = &verb[2..];
        }
        assert!(
            values.next().is_none(),
            "SQL template has fewer verbs than values"
        );
        filled.push_str(rest);
        Statement(Cow::Owned(filled))
    }

    pub fn finish(self) -> Statement {
        assert!(
            !has_placeholder(self.0.as_bytes()),
            "unresolved placeholder in SQL template"
        );
        Statement(self.0)
    }

    fn replace(&self, placeholder: &str, value: &str) -> Self {
        assert!(
            is_placeholder(placeholder),
            "malformed placeholder {placeholder:?}"
        );
        assert!(
            self.0.contains(placeholder),
            "placeholder {placeholder} not found"
        );
        Self(Cow::Owned(self.0.replace(placeholder, value)))
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Quoted(String);

impl Quoted {
    pub fn identifier(name: &str) -> Self {
        let mut quoted = String::with_capacity(name.len() + 2);
        quoted.push('"');
        for character in name.chars().filter(|character| *character != '\0') {
            if character == '"' {
                quoted.push('"');
            }
            quoted.push(character);
        }
        quoted.push('"');
        Self(quoted)
    }

    pub fn literal(value: &str) -> Self {
        assert!(!value.contains('\0'), "NUL in SQL literal");
        Self(format!("'{}'", value.replace('\'', "''")))
    }

    pub fn integer(value: i64) -> Self {
        Self(value.to_string())
    }
}

impl fmt::Display for Quoted {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(&self.0)
    }
}

impl Fragment for Quoted {
    fn text(&self) -> &str {
        &self.0
    }
}

pub trait Fragment: Sync {
    fn text(&self) -> &str;
}

impl Fragment for Statement {
    fn text(&self) -> &str {
        &self.0
    }
}

impl Fragment for Template {
    fn text(&self) -> &str {
        &self.0
    }
}

const MARKERS: [(&str, &str); 2] = [("{{", "}}"), ("/* fragment:", " */")];

fn is_placeholder(text: &str) -> bool {
    MARKERS.iter().any(|(open, close)| {
        text.strip_prefix(open)
            .and_then(|rest| rest.strip_suffix(close))
            .is_some_and(|name| {
                !name.is_empty()
                    && name
                        .bytes()
                        .all(|byte| byte.is_ascii_alphanumeric() || byte == b'_')
            })
    })
}

const fn has_placeholder(bytes: &[u8]) -> bool {
    let mut index = 0;
    while index < bytes.len() {
        if opens_marker(bytes, index, MARKERS[0].0.as_bytes())
            || opens_marker(bytes, index, MARKERS[1].0.as_bytes())
        {
            return true;
        }
        index += 1;
    }
    false
}

const fn opens_marker(bytes: &[u8], at: usize, marker: &[u8]) -> bool {
    if bytes.len() - at < marker.len() {
        return false;
    }
    let mut index = 0;
    while index < marker.len() {
        if bytes[at + index] != marker[index] {
            return false;
        }
        index += 1;
    }
    true
}
