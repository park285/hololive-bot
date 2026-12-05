use std::collections::HashMap;

pub(super) struct Parsed {
    values: HashMap<&'static str, String>,
    pub(super) positional: Vec<String>,
}

impl Parsed {
    pub(super) fn text(&self, name: &str) -> String {
        self.values.get(name).cloned().unwrap_or_default()
    }

    pub(super) fn int(&self, command: &str, name: &str, default: i64) -> Result<i64, String> {
        self.values.get(name).map_or(Ok(default), |value| {
            value.parse().map_err(|_| {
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
    let mut values = HashMap::new();
    let mut index = 0;
    while let Some(arg) = args.get(index) {
        index += 1;
        if arg == "--" {
            break;
        }
        let Some(flag) = flag_text(arg) else {
            index -= 1;
            break;
        };
        let (name, inline) = flag
            .split_once('=')
            .map_or((flag, None), |(name, value)| (name, Some(value.to_owned())));
        let Some(known) = names.iter().copied().find(|known| *known == name) else {
            if matches!(name, "h" | "help") {
                return Ok(None);
            }
            return Err(format!(
                "parse {command} flags: flag provided but not defined: -{name}"
            ));
        };
        let value = if let Some(value) = inline {
            value
        } else {
            let value = args
                .get(index)
                .ok_or_else(|| format!("parse {command} flags: flag needs an argument: -{name}"))?;
            index += 1;
            value.clone()
        };
        values.insert(known, value);
    }
    Ok(Some(Parsed {
        values,
        positional: args[index.min(args.len())..].to_vec(),
    }))
}

fn flag_text(arg: &str) -> Option<&str> {
    let stripped = arg.strip_prefix("--").or_else(|| arg.strip_prefix('-'))?;
    (!stripped.is_empty() && !stripped.starts_with('-')).then_some(stripped)
}
