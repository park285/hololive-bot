#[cfg(test)]
mod tests;

use std::borrow::Cow;
use std::error::Error;

pub type Source = Box<dyn Error + Send + Sync + 'static>;

#[derive(Debug, thiserror::Error)]
#[error("{message}")]
pub struct Failure {
    message: Cow<'static, str>,
    #[source]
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
