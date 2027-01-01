use std::sync::Once;

use super::output::{Stderr, write_line};
use crate::pobroker::ExitReason;

pub struct ExitReporter {
    generation: String,
    once: Once,
    stderr: Stderr,
}

impl ExitReporter {
    pub fn new(generation: &str, stderr: Stderr) -> Self {
        Self {
            generation: generation.to_owned(),
            once: Once::new(),
            stderr,
        }
    }

    pub fn report(&self, reason: ExitReason) {
        self.once.call_once(|| {
            let line = format!(
                "po-broker exit reason={reason} generation={}\n",
                self.generation
            );
            write_line(&self.stderr, &line);
        });
    }
}
