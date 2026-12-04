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
