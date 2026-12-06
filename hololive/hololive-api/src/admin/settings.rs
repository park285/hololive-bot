use std::fmt;
use std::fs::DirBuilder;
use std::io;
use std::os::unix::fs::DirBuilderExt;
use std::path::{Path, PathBuf};
use std::sync::{Mutex, MutexGuard, PoisonError};

use hololive_shared::alarmtiming::{Settings, configured_targets, read_settings};
use hololive_shared::failure::Failure;

mod applier;
#[cfg(test)]
mod tests;

pub use applier::{Applied, Applier, ApplyError, Outcome, Runtime};

const DIRECTORY_MODE: u32 = 0o750;

#[derive(Debug)]
pub enum Error {
    Read(Failure),
    NonPositiveAdvance,
    CreateDirectory(io::Error),
    CreateTemp(io::Error),
    Write(io::Error),
    Sync(io::Error),
    Replace(io::Error),
}

impl fmt::Display for Error {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(match self {
            Self::Read(_) => "new settings service",
            Self::NonPositiveAdvance => "alarmAdvanceMinutes must be greater than 0",
            Self::CreateDirectory(_) => "create settings directory",
            Self::CreateTemp(_) => "create temp settings file",
            Self::Write(_) => "write settings",
            Self::Sync(_) => "sync settings",
            Self::Replace(_) => "replace settings file",
        })
    }
}

impl std::error::Error for Error {
    fn source(&self) -> Option<&(dyn std::error::Error + 'static)> {
        match self {
            Self::Read(source) => Some(source),
            Self::NonPositiveAdvance => None,
            Self::CreateDirectory(source)
            | Self::CreateTemp(source)
            | Self::Write(source)
            | Self::Sync(source)
            | Self::Replace(source) => Some(source),
        }
    }
}

#[derive(Debug)]
pub struct Service {
    path: PathBuf,
    current: Mutex<Settings>,
}

impl Service {
    pub fn build(path: PathBuf, configured: &[i64]) -> Result<Self, Error> {
        tracing::info!(path = %path.display(), "Using settings file path");
        let targets = configured_targets(configured);
        let defaults = Settings {
            alarm_advance_minutes: targets[0],
            target_minutes: targets,
        };
        Self::with_defaults(path, &defaults)
    }

    pub fn with_defaults(path: PathBuf, defaults: &Settings) -> Result<Self, Error> {
        let current = match read_settings(&path).map_err(Error::Read)? {
            Some(stored) => stored,
            None => Settings {
                alarm_advance_minutes: defaults.alarm_advance_minutes,
                target_minutes: configured_targets(&defaults.target_minutes),
            },
        };
        Ok(Self {
            path,
            current: Mutex::new(current),
        })
    }

    pub fn path(&self) -> &Path {
        &self.path
    }

    pub fn get(&self) -> Settings {
        self.lock().clone()
    }

    pub fn update(&self, settings: &Settings) -> Result<(), Error> {
        let mut current = self.lock();
        if settings.alarm_advance_minutes <= 0 {
            return Err(Error::NonPositiveAdvance);
        }
        let directory = self.directory();
        if let Some(directory) = directory {
            DirBuilder::new()
                .recursive(true)
                .mode(DIRECTORY_MODE)
                .create(directory)
                .map_err(Error::CreateDirectory)?;
        }
        let candidate = Settings {
            alarm_advance_minutes: settings.alarm_advance_minutes,
            target_minutes: configured_targets(&settings.target_minutes),
        };
        self.persist(directory.unwrap_or_else(|| Path::new(".")), &candidate)?;
        *current = candidate;
        Ok(())
    }

    fn directory(&self) -> Option<&Path> {
        self.path
            .parent()
            .filter(|directory| !directory.as_os_str().is_empty() && *directory != Path::new("."))
    }

    fn persist(&self, directory: &Path, candidate: &Settings) -> Result<(), Error> {
        let mut prefix = self.path.file_name().unwrap_or_default().to_os_string();
        prefix.push(".tmp-");
        let mut temp = tempfile::Builder::new()
            .prefix(&prefix)
            .tempfile_in(directory)
            .map_err(Error::CreateTemp)?;
        serde_json::to_writer(&mut temp, candidate).map_err(|error| Error::Write(error.into()))?;
        temp.as_file().sync_all().map_err(Error::Sync)?;
        temp.persist(&self.path)
            .map_err(|error| Error::Replace(error.error))?;
        Ok(())
    }

    fn lock(&self) -> MutexGuard<'_, Settings> {
        self.current.lock().unwrap_or_else(PoisonError::into_inner)
    }
}
