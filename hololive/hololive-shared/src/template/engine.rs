use std::fmt;

use minijinja::syntax::SyntaxConfig;
use minijinja::{AutoEscape, Environment, ErrorKind, UndefinedBehavior, Value};

use super::{TemplateKey, context, filters};

#[cfg(test)]
mod tests;

const NAME: &str = "notification";
pub(super) const SOURCE_LIMIT: usize = 64 * 1024;
pub(super) const OUTPUT_LIMIT: usize = 64 * 1024;
const FUEL: u64 = 200_000;

#[derive(Debug)]
pub enum Invalid {
    TooLarge { bytes: usize },
    Syntax(minijinja::Error),
    UnknownVariable(String),
    Unresolved(minijinja::Error),
}

impl fmt::Display for Invalid {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::TooLarge { bytes } => {
                write!(f, "template body {bytes} bytes exceeds {SOURCE_LIMIT}")
            }
            Self::Syntax(source) => write!(f, "parse template: {source}"),
            Self::UnknownVariable(name) => write!(f, "template references unknown variable {name}"),
            Self::Unresolved(source) => write!(f, "template references {source}"),
        }
    }
}

impl std::error::Error for Invalid {
    fn source(&self) -> Option<&(dyn std::error::Error + 'static)> {
        match self {
            Self::Syntax(source) | Self::Unresolved(source) => Some(source),
            Self::TooLarge { .. } | Self::UnknownVariable(_) => None,
        }
    }
}

#[derive(Debug)]
pub enum RenderError {
    Engine(minijinja::Error),
    OutputTooLarge { bytes: usize },
}

impl fmt::Display for RenderError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Engine(source) => write!(f, "execute template: {source}"),
            Self::OutputTooLarge { bytes } => {
                write!(f, "template output {bytes} bytes exceeds {OUTPUT_LIMIT}")
            }
        }
    }
}

impl std::error::Error for RenderError {
    fn source(&self) -> Option<&(dyn std::error::Error + 'static)> {
        match self {
            Self::Engine(source) => Some(source),
            Self::OutputTooLarge { .. } => None,
        }
    }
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
        let output = self
            .env
            .get_template(NAME)
            .and_then(|template| template.render(context))
            .map_err(RenderError::Engine)?;
        if output.len() > OUTPUT_LIMIT {
            return Err(RenderError::OutputTooLarge {
                bytes: output.len(),
            });
        }
        Ok(output)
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
        if let Err(RenderError::Engine(error)) = compiled.render(probe)
            && unresolved(error.kind())
        {
            return Err(Invalid::Unresolved(error));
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
