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
    notes: Vec<String>,
}

impl Failure {
    pub fn new(message: impl Into<Cow<'static, str>>) -> Self {
        Self {
            message: message.into(),
            source: None,
            notes: Vec::new(),
        }
    }

    pub fn wrap(message: impl Into<Cow<'static, str>>, source: impl Into<Source>) -> Self {
        Self {
            message: message.into(),
            source: Some(source.into()),
            notes: Vec::new(),
        }
    }

    #[must_use]
    pub fn with_note(mut self, note: impl Into<String>) -> Self {
        self.notes.push(note.into());
        self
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
    let mut text = String::new();
    let mut notes = Vec::new();
    let mut source = Some(error);
    while let Some(cause) = source {
        if !text.is_empty() {
            text.push_str(": ");
        }
        text.push_str(&cause.to_string());
        if let Some(failure) = cause.downcast_ref::<Failure>() {
            notes.extend(&failure.notes);
        }
        source = cause.source();
    }
    for note in notes {
        text.push('\n');
        text.push_str(note);
    }
    text
}
