#[cfg(test)]
mod tests;

use std::borrow::Cow;
use std::error::Error;
use std::fmt;

pub type Source = Box<dyn Error + Send + Sync + 'static>;

#[derive(Debug)]
pub struct Failure {
    message: Cow<'static, str>,
    source: Option<Source>,
}

impl Failure {
    pub fn new(message: impl Into<Cow<'static, str>>) -> Self {
        Self {
            message: message.into(),
            source: None,
        }
    }

    pub fn wrap(message: impl Into<Cow<'static, str>>, source: impl Into<Source>) -> Self {
        Self {
            message: message.into(),
            source: Some(source.into()),
        }
    }

    pub fn join(failures: impl IntoIterator<Item = Self>) -> Option<Self> {
        let texts: Vec<String> = failures
            .into_iter()
            .map(|failure| render(&failure))
            .collect();
        (!texts.is_empty()).then(|| Self::new(texts.join("\n")))
    }
}

impl fmt::Display for Failure {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        formatter.write_str(&self.message)
    }
}

impl Error for Failure {
    fn source(&self) -> Option<&(dyn Error + 'static)> {
        self.source
            .as_deref()
            .map(|source| source as &(dyn Error + 'static))
    }
}

pub trait Context<T> {
    fn context(self, message: impl Into<Cow<'static, str>>) -> Result<T, Failure>;
}

impl<T, E: Into<Source>> Context<T> for Result<T, E> {
    fn context(self, message: impl Into<Cow<'static, str>>) -> Result<T, Failure> {
        self.map_err(|error| Failure::wrap(message, error))
    }
}

pub fn render(error: &(dyn Error + 'static)) -> String {
    let mut text = error.to_string();
    let mut source = error.source();
    while let Some(cause) = source {
        text.push_str(": ");
        text.push_str(&cause.to_string());
        source = cause.source();
    }
    text
}
