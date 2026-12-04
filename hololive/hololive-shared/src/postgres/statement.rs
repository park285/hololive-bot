use std::borrow::Cow;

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
            assert!(
                matches!(verb.as_bytes().get(1), Some(b's' | b'd')),
                "unsupported verb in SQL template"
            );
            let value = values
                .next()
                .expect("SQL template has more verbs than values");
            filled.push_str(head);
            filled.push_str(value.text());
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
            self.0.contains(placeholder),
            "placeholder {placeholder} not found"
        );
        Self(Cow::Owned(self.0.replace(placeholder, value)))
    }
}

pub trait Fragment {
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

const fn has_placeholder(bytes: &[u8]) -> bool {
    let mut index = 1;
    while index < bytes.len() {
        if bytes[index - 1] == b'{' && bytes[index] == b'{' {
            return true;
        }
        index += 1;
    }
    false
}
