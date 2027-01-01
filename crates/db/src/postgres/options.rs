use std::collections::BTreeMap;
use std::time::Duration;

use super::error::ConfigError;
use super::statement::Statement;
use crate::sqlsplit::is_space;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct PoolOptions {
    pub min_conns: usize,
    pub max_conns: usize,
    pub max_lifetime: Duration,
    pub lifetime_jitter: Duration,
    pub max_idle: Duration,
    pub health_check_period: Duration,
    pub acquire_ping_timeout: Duration,
}

impl PoolOptions {
    fn validate(&self) -> Result<(), ConfigError> {
        if self.max_conns == 0 {
            return Err(ConfigError::MaxConnsRequired);
        }
        if self.min_conns > self.max_conns {
            return Err(ConfigError::MinConnsAboveMax {
                min: self.min_conns,
                max: self.max_conns,
            });
        }
        let required = [
            self.max_lifetime,
            self.max_idle,
            self.health_check_period,
            self.acquire_ping_timeout,
        ];
        if required.iter().any(Duration::is_zero) {
            return Err(ConfigError::DurationsRequired);
        }
        Ok(())
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct CancelPolicy {
    pub cancel_delay: Duration,
    pub deadline_delay: Duration,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct AcquirePolicy {
    pub reserved_conns: usize,
    pub timeout: Duration,
}

#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct RuntimeParams(BTreeMap<String, String>);

impl RuntimeParams {
    pub fn set(mut self, name: &str, value: &str) -> Result<Self, ConfigError> {
        let valid_name = !name.is_empty()
            && name
                .bytes()
                .all(|byte| byte.is_ascii_alphanumeric() || byte == b'_' || byte == b'.');
        if !valid_name || value.contains('\0') {
            return Err(ConfigError::RuntimeParamInvalid);
        }
        self.0.insert(name.to_owned(), value.to_owned());
        Ok(self)
    }

    pub fn with_startup_options(mut self, raw: &str) -> Result<Self, ConfigError> {
        let mut tokens = startup_tokens(raw)?.into_iter();
        while let Some(token) = tokens.next() {
            let inline = token.strip_prefix("--").or_else(|| {
                token
                    .strip_prefix("-c")
                    .filter(|setting| !setting.is_empty())
            });
            let setting = match inline {
                Some(setting) => setting.to_owned(),
                None if token == "-c" => tokens.next().ok_or(ConfigError::StartupOptionsInvalid)?,
                None => return Err(ConfigError::StartupOptionsInvalid),
            };
            let (name, value) = setting
                .split_once('=')
                .ok_or(ConfigError::StartupOptionsInvalid)?;
            self = self.set(&name.replace('-', "_"), value)?;
        }
        Ok(self)
    }

    pub(super) fn options(&self) -> String {
        let mut options = String::new();
        for (name, value) in self
            .0
            .iter()
            .filter(|(name, _)| *name != "application_name")
        {
            if !options.is_empty() {
                options.push(' ');
            }
            options.push_str("-c ");
            options.push_str(name);
            options.push('=');
            push_escaped(&mut options, value);
        }
        options
    }

    pub(super) fn apply(&self, config: &mut tokio_postgres::Config) {
        if let Some(name) = self.0.get("application_name") {
            config.application_name(name);
        }
        let options = self.options();
        if !options.is_empty() {
            config.options(&options);
        }
    }
}

fn startup_tokens(raw: &str) -> Result<Vec<String>, ConfigError> {
    let mut tokens = Vec::new();
    let mut current = String::new();
    let mut characters = raw.chars();
    while let Some(character) = characters.next() {
        match character {
            '\\' => current.push(
                characters
                    .next()
                    .ok_or(ConfigError::StartupOptionsInvalid)?,
            ),
            space if separates_options(space) => {
                if !current.is_empty() {
                    tokens.push(std::mem::take(&mut current));
                }
            }
            other => current.push(other),
        }
    }
    if !current.is_empty() {
        tokens.push(current);
    }
    Ok(tokens)
}

fn separates_options(character: char) -> bool {
    u8::try_from(character).is_ok_and(is_space)
}

fn push_escaped(options: &mut String, value: &str) {
    for character in value.chars() {
        if character == '\\' || separates_options(character) {
            options.push('\\');
        }
        options.push(character);
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Options {
    pub pool: PoolOptions,
    pub startup_ping_timeout: Duration,
    pub runtime_params: RuntimeParams,
    pub cancel: Option<CancelPolicy>,
    pub acquire: Option<AcquirePolicy>,
    pub after_connect: Option<Statement>,
}

impl Options {
    pub fn validate(&self) -> Result<(), ConfigError> {
        self.pool.validate()?;
        if self.startup_ping_timeout.is_zero() {
            return Err(ConfigError::DurationsRequired);
        }
        if let Some(cancel) = self.cancel
            && cancel.deadline_delay <= cancel.cancel_delay
        {
            return Err(ConfigError::CancelPolicyInvalid);
        }
        if let Some(acquire) = self.acquire
            && (acquire.reserved_conns >= self.pool.max_conns || acquire.timeout.is_zero())
        {
            return Err(ConfigError::AcquirePolicyInvalid);
        }
        Ok(())
    }
}
