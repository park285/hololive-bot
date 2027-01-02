use std::io::Write;
use std::sync::{Arc, Mutex, PoisonError};

pub type Stderr = Arc<Mutex<dyn Write + Send>>;

pub fn write_line(stderr: &Stderr, line: &str) {
    let _ = stderr
        .lock()
        .unwrap_or_else(PoisonError::into_inner)
        .write_all(line.as_bytes());
}
