use std::time::Duration;

use hololive_process::goflag::{self, FlagError, Kind};

use crate::migration_runner::{MAX_STATEMENT_TIMEOUT, Mode};

const DEPLOYMENT_ARGS: [&str; 3] = ["--schema-only", "--initialize", "--check"];
const SPECS: [(&str, Kind); 5] = [
    ("check", Kind::Bool),
    ("configure-login-roles", Kind::Bool),
    ("initialize", Kind::Bool),
    ("schema-only", Kind::Bool),
    ("statement-timeout", Kind::Value),
];
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Invocation {
    pub mode: Mode,
    pub statement_timeout: Duration,
}

#[derive(Debug, Clone, PartialEq, Eq, thiserror::Error)]
pub enum ArgsError {
    #[error("flag: help requested")]
    Help,
    #[error("bad flag syntax: {0}")]
    BadSyntax(String),
    #[error("specify --schema-only, --check, or --initialize")]
    DeploymentOnly,
    #[error("flag provided but not defined: -{0}")]
    UnknownFlag(String),
    #[error("flag needs an argument: -{0}")]
    MissingValue(String),
    #[error("{}", bad_value_message(flag, value))]
    BadValue { flag: String, value: String },
    #[error("unexpected positional argument")]
    Positional,
    #[error("select a single migration or login-role operation")]
    MultipleModes,
    #[error("statement-timeout must be between 0 and 10m0s")]
    StatementTimeout,
}

impl ArgsError {
    pub const fn is_usage(&self) -> bool {
        matches!(
            self,
            Self::Help
                | Self::BadSyntax(_)
                | Self::UnknownFlag(_)
                | Self::MissingValue(_)
                | Self::BadValue { .. }
        )
    }
}

impl From<FlagError> for ArgsError {
    fn from(error: FlagError) -> Self {
        match error {
            FlagError::Help => Self::Help,
            FlagError::BadSyntax(arg) => Self::BadSyntax(arg),
            FlagError::UnknownFlag(flag) => Self::UnknownFlag(flag),
            FlagError::MissingValue(flag) => Self::MissingValue(flag),
        }
    }
}

pub fn parse(args: &[String], deployment_only: bool) -> Result<Invocation, ArgsError> {
    let deployable = matches!(args, [only] if DEPLOYMENT_ARGS.contains(&only.as_str()));
    if deployment_only && !deployable {
        return Err(ArgsError::DeploymentOnly);
    }
    let mut flags = Flags::default();
    let rest = goflag::parse(&SPECS, args, |name, value| flags.set(name, value))?;
    if !rest.is_empty() {
        return Err(ArgsError::Positional);
    }
    flags.invocation()
}

#[derive(Default)]
struct Flags {
    modes: [bool; 4],
    statement_timeout: Option<Duration>,
    negative_timeout: bool,
}

const MODE_FLAGS: [(&str, Mode); 4] = [
    ("check", Mode::Check),
    ("configure-login-roles", Mode::ConfigureLoginRoles),
    ("initialize", Mode::Initialize),
    ("schema-only", Mode::SchemaOnly),
];

impl Flags {
    fn set(&mut self, name: &str, value: Option<&str>) -> Result<(), ArgsError> {
        if name == "statement-timeout" {
            let value = value.unwrap_or_default();
            let (negative, timeout) =
                goflag::parse_duration(value).ok_or_else(|| bad_value(name, value))?;
            self.negative_timeout = negative;
            self.statement_timeout = Some(timeout);
            return Ok(());
        }
        let index = MODE_FLAGS
            .iter()
            .position(|(flag, _)| *flag == name)
            .ok_or_else(|| ArgsError::UnknownFlag(name.to_owned()))?;
        self.modes[index] = match value {
            None => true,
            Some(value) => goflag::parse_bool(value).ok_or_else(|| bad_value(name, value))?,
        };
        Ok(())
    }

    fn invocation(self) -> Result<Invocation, ArgsError> {
        let mut selected = MODE_FLAGS
            .iter()
            .zip(self.modes)
            .filter_map(|((_, mode), on)| on.then_some(*mode));
        let mode = selected.next().unwrap_or_default();
        if selected.next().is_some() {
            return Err(ArgsError::MultipleModes);
        }
        let statement_timeout = self.statement_timeout.unwrap_or_default();
        if self.negative_timeout || statement_timeout > MAX_STATEMENT_TIMEOUT {
            return Err(ArgsError::StatementTimeout);
        }
        Ok(Invocation {
            mode,
            statement_timeout,
        })
    }
}

fn bad_value_message(flag: &str, value: &str) -> String {
    if flag == "statement-timeout" {
        format!("invalid value {value:?} for flag -{flag}: parse error")
    } else {
        format!("invalid boolean value {value:?} for -{flag}: parse error")
    }
}

fn bad_value(flag: &str, value: &str) -> ArgsError {
    ArgsError::BadValue {
        flag: flag.to_owned(),
        value: value.to_owned(),
    }
}
