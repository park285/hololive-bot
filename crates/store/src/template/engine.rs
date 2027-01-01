use minijinja::ErrorKind;
use templates::{Bundle, Contract, Engine, Entry, Key, Problem, Scope, Spec};
use thiserror::Error;

use super::{
    context, filters,
    key::{Format, TemplateKey},
    strings,
};

#[cfg(test)]
mod tests;

pub(super) const CONTRACT: &str = "hololive/ko/v1";
pub(super) const SOURCE_LIMIT: usize = 64 * 1024;
pub(super) const OUTPUT_LIMIT: usize = 64 * 1024;

#[derive(Debug, Error)]
pub enum Invalid {
    #[error("template body {bytes} bytes exceeds {SOURCE_LIMIT}")]
    TooLarge { bytes: usize },
    #[error("parse template: {0}")]
    Syntax(#[source] minijinja::Error),
    #[error("template references unknown variable {0}")]
    UnknownVariable(String),
    #[error("template references {0}")]
    Unresolved(#[source] minijinja::Error),
    #[error("template exceeds its render budget on sample data: {0}")]
    Budget(#[source] RenderError),
    #[error("template fails on sample data: {0}")]
    Render(#[source] minijinja::Error),
    #[error(transparent)]
    Catalog(#[from] templates::Error),
}

#[derive(Debug, Error)]
pub enum RenderError {
    #[error("execute template: {0}")]
    Engine(#[source] minijinja::Error),
    #[error("template output needs at least {bytes} bytes, exceeding {OUTPUT_LIMIT}")]
    OutputTooLarge { bytes: usize },
    #[error(transparent)]
    Catalog(templates::Error),
}

impl From<templates::Error> for RenderError {
    fn from(error: templates::Error) -> Self {
        match error {
            templates::Error::Template {
                problem: Problem::Jinja(source),
                ..
            } => Self::Engine(source),
            templates::Error::Template {
                problem: Problem::TooLong,
                ..
            } => Self::OutputTooLarge {
                bytes: OUTPUT_LIMIT + 1,
            },
            other => Self::Catalog(other),
        }
    }
}

pub(super) fn key(name: TemplateKey, format: Format) -> Key {
    Key::new(name.into_str(), "ko", format.into_str())
}

fn notification(name: TemplateKey, format: Format) -> Spec {
    let mut spec = Spec::simple(key(name, format), &[]);
    spec.engine = Engine::MiniJinja;
    spec.max_source_bytes = SOURCE_LIMIT;
    spec.max_output_bytes = OUTPUT_LIMIT;
    spec.samples = context::probes(name).into();
    spec.optional = spec.samples[0]
        .as_object()
        .expect("notification context is a struct")
        .keys()
        .cloned()
        .collect();
    spec
}

pub fn contract() -> Result<Contract, templates::Error> {
    let notifications = TemplateKey::ALL
        .into_iter()
        .flat_map(|name| Format::ALL.map(|format| notification(name, format)));
    let literals = strings::KEYS.iter().map(|name| {
        let mut spec = Spec::simple(Key::new(name, "ko", "plain"), &[]);
        spec.engine = Engine::Literal;
        spec
    });
    Ok(Contract::new(CONTRACT, notifications.chain(literals))?
        .with_jinja_filters(filters::register))
}

pub fn validate(name: TemplateKey, body: &str) -> Result<(), Invalid> {
    if body.len() > SOURCE_LIMIT {
        return Err(Invalid::TooLarge { bytes: body.len() });
    }
    let spec = notification(name, Format::Plain);
    let entry = Entry {
        key: spec.key.clone(),
        scope: Scope::Base,
        body: body.to_owned(),
    };
    let contract = Contract::new(CONTRACT, [spec])?.with_jinja_filters(filters::register);
    contract
        .validate(Bundle {
            id: "preview".into(),
            defaults_ref: "preview".into(),
            contract_id: CONTRACT.into(),
            entries: vec![entry],
        })
        .map(drop)
        .map_err(invalid)
}

fn invalid(error: templates::Error) -> Invalid {
    match error {
        templates::Error::Template {
            problem: Problem::Unknown(name),
            ..
        } => Invalid::UnknownVariable(name),
        templates::Error::Template {
            problem: Problem::Jinja(error),
            ..
        } => match error.kind() {
            ErrorKind::SyntaxError => Invalid::Syntax(error),
            ErrorKind::UndefinedError
            | ErrorKind::UnknownFilter
            | ErrorKind::UnknownTest
            | ErrorKind::UnknownFunction
            | ErrorKind::UnknownMethod => Invalid::Unresolved(error),
            ErrorKind::OutOfFuel => Invalid::Budget(RenderError::Engine(error)),
            _ => Invalid::Render(error),
        },
        error @ templates::Error::Template {
            problem: Problem::TooLong,
            ..
        } => Invalid::Budget(error.into()),
        other => Invalid::Catalog(other),
    }
}
