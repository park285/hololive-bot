use std::collections::HashMap;

use hololive_process::goflag::{self, FlagError, Kind};

pub(super) struct Parsed {
    values: HashMap<&'static str, String>,
    pub(super) positional: Vec<String>,
}

impl Parsed {
    pub(super) fn get(&self, name: &str) -> Option<&str> {
        self.values.get(name).map(String::as_str)
    }

    pub(super) fn text(&self, name: &str) -> String {
        self.values.get(name).cloned().unwrap_or_default()
    }

    pub(super) fn int(&self, command: &str, name: &str, default: i64) -> Result<i64, String> {
        self.values.get(name).map_or(Ok(default), |value| {
            goflag::parse_int(value).ok_or_else(|| {
                format!(
                    "parse {command} flags: invalid value {value:?} for flag -{name}: parse error"
                )
            })
        })
    }
}

pub(super) fn parse(
    command: &str,
    args: &[String],
    names: &[&'static str],
) -> Result<Option<Parsed>, String> {
    let specs: Vec<(&'static str, Kind)> = names.iter().map(|name| (*name, Kind::Value)).collect();
    let mut values = HashMap::new();
    let parsed = goflag::parse(&specs, args, |name, value| {
        values.insert(name, value.unwrap_or_default().to_owned());
        Ok::<(), FlagError>(())
    });
    match parsed {
        Ok(positional) => Ok(Some(Parsed {
            values,
            positional: positional.to_vec(),
        })),
        Err(FlagError::Help) => Ok(None),
        Err(error) => Err(format!("parse {command} flags: {error}")),
    }
}
