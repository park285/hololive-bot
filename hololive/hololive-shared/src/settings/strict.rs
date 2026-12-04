use std::ffi::OsString;
use std::fmt;

use envutil::Env;

pub struct Strict<'a> {
    env: &'a Env,
    errors: Vec<EnvError>,
}

#[derive(Debug)]
pub enum EnvError {
    Invalid(envutil::Error),
    NotUtf8(String),
}

impl fmt::Display for EnvError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Invalid(source) => source.fmt(f),
            Self::NotUtf8(key) => write!(f, "envutil: env {key} is not valid UTF-8"),
        }
    }
}

impl<'a> Strict<'a> {
    pub const fn new(env: &'a Env) -> Self {
        Self {
            env,
            errors: Vec::new(),
        }
    }

    pub fn string(&mut self, key: &str, default: &str) -> String {
        let value = self.env.string(key, default).map_err(EnvError::Invalid);
        self.keep(value)
    }

    pub fn raw(&mut self, key: &str) -> String {
        let value = self.env.var_os(key).map_or_else(
            || Ok(String::new()),
            |value: OsString| {
                value
                    .into_string()
                    .map_err(|_| EnvError::NotUtf8(key.to_owned()))
            },
        );
        self.keep(value)
    }

    pub fn int(&mut self, key: &str, default: i64) -> i64 {
        let value = self.env.int(key, default).map_err(EnvError::Invalid);
        self.keep(value)
    }

    pub fn bool(&mut self, key: &str, default: bool) -> bool {
        let value = self.env.bool(key, default).map_err(EnvError::Invalid);
        self.keep(value)
    }

    pub fn finish(self, context: &'static str) -> Result<(), LoadError> {
        if self.errors.is_empty() {
            Ok(())
        } else {
            Err(LoadError {
                context,
                errors: EnvErrors(self.errors),
            })
        }
    }

    fn keep<T: Default>(&mut self, value: Result<T, EnvError>) -> T {
        value.unwrap_or_else(|error| {
            self.errors.push(error);
            T::default()
        })
    }
}

#[derive(Debug)]
pub struct EnvErrors(Vec<EnvError>);

impl EnvErrors {
    pub fn iter(&self) -> impl Iterator<Item = &EnvError> {
        self.0.iter()
    }
}

impl fmt::Display for EnvErrors {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        for (index, error) in self.0.iter().enumerate() {
            if index > 0 {
                f.write_str("\n")?;
            }
            error.fmt(f)?;
        }
        Ok(())
    }
}

#[derive(Debug)]
pub struct LoadError {
    pub context: &'static str,
    pub errors: EnvErrors,
}

impl fmt::Display for LoadError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "{}: {}", self.context, self.errors)
    }
}

impl std::error::Error for LoadError {}
