use std::{fmt, io};

use minijinja::syntax::SyntaxConfig;
use minijinja::{AutoEscape, Environment, ErrorKind, UndefinedBehavior, Value};

use super::{TemplateKey, context, filters};

#[cfg(test)]
mod tests;

const NAME: &str = "notification";
pub(super) const SOURCE_LIMIT: usize = 64 * 1024;
pub(super) const OUTPUT_LIMIT: usize = 64 * 1024;
const FUEL: u64 = 200_000;

use thiserror::Error;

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
}

#[derive(Debug, Error)]
pub enum RenderError {
    #[error("execute template: {0}")]
    Engine(#[source] minijinja::Error),
    #[error("template output {bytes} bytes exceeds {OUTPUT_LIMIT}")]
    OutputTooLarge { bytes: usize },
}

pub(super) struct Compiled {
    env: Environment<'static>,
}

impl fmt::Debug for Compiled {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("Compiled").finish_non_exhaustive()
    }
}

impl Compiled {
    pub(super) fn new(body: String) -> Result<Self, Invalid> {
        if body.len() > SOURCE_LIMIT {
            return Err(Invalid::TooLarge { bytes: body.len() });
        }
        let mut env = environment().map_err(Invalid::Syntax)?;
        env.add_template_owned(NAME, body)
            .map_err(Invalid::Syntax)?;
        Ok(Self { env })
    }

    pub(super) fn render(&self, context: &Value) -> Result<String, RenderError> {
        let mut output = Bounded::default();
        let rendered = self
            .env
            .get_template(NAME)
            .and_then(|template| template.render_captured_to(context, &mut output).map(drop));
        if let Some(bytes) = output.overflow {
            return Err(RenderError::OutputTooLarge { bytes });
        }
        rendered.map_err(RenderError::Engine)?;
        String::from_utf8(output.bytes).map_err(|_| {
            RenderError::Engine(minijinja::Error::new(
                ErrorKind::WriteFailure,
                "template output is not UTF-8",
            ))
        })
    }

    fn unknown_variable(&self, context: &Value) -> Option<String> {
        let template = self.env.get_template(NAME).ok()?;
        let mut names: Vec<String> = template.undeclared_variables(false).into_iter().collect();
        names.sort_unstable();
        names.into_iter().find(|name| {
            self.env.globals().all(|(global, _)| global != name)
                && context
                    .get_attr(name)
                    .is_ok_and(|value| value.is_undefined())
        })
    }
}

#[derive(Default)]
struct Bounded {
    bytes: Vec<u8>,
    overflow: Option<usize>,
}

impl io::Write for Bounded {
    fn write(&mut self, chunk: &[u8]) -> io::Result<usize> {
        let attempted = self.bytes.len().saturating_add(chunk.len());
        if attempted > OUTPUT_LIMIT {
            self.overflow = Some(attempted);
            return Err(io::Error::other("template output limit reached"));
        }
        self.bytes.extend_from_slice(chunk);
        Ok(chunk.len())
    }

    fn flush(&mut self) -> io::Result<()> {
        Ok(())
    }
}

fn environment() -> Result<Environment<'static>, minijinja::Error> {
    let mut env = Environment::new();
    env.set_syntax(
        SyntaxConfig::builder()
            .keep_trailing_newline(true)
            .build()?,
    );
    env.set_auto_escape_callback(|_| AutoEscape::None);
    env.set_undefined_behavior(UndefinedBehavior::Strict);
    env.set_fuel(Some(FUEL));
    filters::register(&mut env);
    Ok(env)
}

pub fn validate(key: TemplateKey, body: &str) -> Result<(), Invalid> {
    let compiled = Compiled::new(body.to_owned())?;
    let probes = context::probes(key);
    if let Some(name) = compiled.unknown_variable(&probes[0]) {
        return Err(Invalid::UnknownVariable(name));
    }
    for probe in &probes {
        match compiled.render(probe) {
            Err(RenderError::Engine(error)) if unresolved(error.kind()) => {
                return Err(Invalid::Unresolved(error));
            }
            Err(error @ RenderError::OutputTooLarge { .. }) => return Err(Invalid::Budget(error)),
            Err(RenderError::Engine(error)) if error.kind() == ErrorKind::OutOfFuel => {
                return Err(Invalid::Budget(RenderError::Engine(error)));
            }
            Err(RenderError::Engine(error)) => return Err(Invalid::Render(error)),
            Ok(_) => {}
        }
    }
    Ok(())
}

const fn unresolved(kind: ErrorKind) -> bool {
    matches!(
        kind,
        ErrorKind::UndefinedError
            | ErrorKind::UnknownFilter
            | ErrorKind::UnknownTest
            | ErrorKind::UnknownFunction
            | ErrorKind::UnknownMethod
    )
}
