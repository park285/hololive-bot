mod args;
mod bootstrap;
mod connection;
mod golden;
mod live;
mod logging;
mod report;

use envutil::Env;

fn env(vars: &[(&str, &str)]) -> Env {
    Env::from_pairs(vars.iter().map(|(key, value)| (*key, *value)))
}
