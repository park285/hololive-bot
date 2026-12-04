mod golden;
mod health;
mod listener;
mod signals;

use std::sync::{Arc, Mutex, PoisonError};

use super::{Stderr, run};

struct Captured {
    exit: u8,
    stdout: String,
    stderr: String,
}

fn capture(args: &[String]) -> Captured {
    let buffer = Arc::new(Mutex::new(Vec::new()));
    let stderr: Stderr = buffer.clone();
    let mut stdout = Vec::new();
    let exit = run(args, &mut stdout, &stderr);
    let stderr = buffer
        .lock()
        .unwrap_or_else(PoisonError::into_inner)
        .clone();
    Captured {
        exit,
        stdout: String::from_utf8(stdout).expect("stdout is UTF-8"),
        stderr: String::from_utf8(stderr).expect("stderr is UTF-8"),
    }
}

fn mask_generation(text: &str) -> String {
    text.split(' ')
        .map(|word| match word.strip_prefix("generation=") {
            Some(rest) if rest.trim_end().len() == 36 => {
                format!("generation={{{{generation}}}}{}", &rest[36..])
            }
            _ => word.to_owned(),
        })
        .collect::<Vec<_>>()
        .join(" ")
}

fn strings(args: &[&str]) -> Vec<String> {
    args.iter().map(|arg| (*arg).to_owned()).collect()
}
