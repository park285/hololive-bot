use std::fmt;
use std::future::Future;
use std::pin::Pin;
use std::sync::Arc;

use super::{ExecutionProfile, ProfileError};
use crate::collecterr::CollectError;
use crate::collection::{CollectResult, JobContract, JobKind, JobRunner, RunInput};

pub type CollectFuture<'a> =
    Pin<Box<dyn Future<Output = Result<CollectResult, CollectError>> + Send + 'a>>;

pub trait Collector: Send + Sync {
    fn job(&self) -> JobKind;

    fn collect<'a>(&'a self, input: &'a RunInput) -> CollectFuture<'a>;
}

impl<T: JobRunner> Collector for T {
    fn job(&self) -> JobKind {
        JobRunner::job(self)
    }

    fn collect<'a>(&'a self, input: &'a RunInput) -> CollectFuture<'a> {
        Box::pin(JobRunner::collect(self, input))
    }
}

#[derive(Clone)]
pub struct Registered {
    runner: Arc<dyn Collector>,
    profile: ExecutionProfile,
}

impl Registered {
    pub fn job(&self) -> JobKind {
        self.runner.job()
    }

    pub fn contract(&self) -> &'static JobContract {
        self.job().contract()
    }

    pub const fn profile(&self) -> ExecutionProfile {
        self.profile
    }

    pub const fn runner(&self) -> &Arc<dyn Collector> {
        &self.runner
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum RegistryError {
    Duplicate(JobKind),
    Profile { job: JobKind, error: ProfileError },
    Incomplete,
}

impl fmt::Display for RegistryError {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Duplicate(job) => {
                write!(formatter, "register collection job runner: duplicate {job}")
            }
            Self::Profile { job, error } => write!(
                formatter,
                "register collection job runner: execution profile {job}: {error}"
            ),
            Self::Incomplete => formatter
                .write_str("register collection job runner: job contract coverage is incomplete"),
        }
    }
}

impl std::error::Error for RegistryError {}

#[derive(Clone)]
pub struct Registry(Vec<Registered>);

impl Registry {
    pub fn new(
        runners: Vec<Arc<dyn Collector>>,
        profile: impl Fn(JobKind) -> Result<ExecutionProfile, ProfileError>,
    ) -> Result<Self, RegistryError> {
        let mut registered: Vec<Registered> = Vec::with_capacity(runners.len());
        for runner in runners {
            let job = runner.job();
            if registered.iter().any(|entry| entry.job() == job) {
                return Err(RegistryError::Duplicate(job));
            }
            let profile = profile(job).map_err(|error| RegistryError::Profile { job, error })?;
            registered.push(Registered { runner, profile });
        }
        if registered.len() != JobKind::ALL.len() {
            return Err(RegistryError::Incomplete);
        }
        Ok(Self(registered))
    }

    pub fn runners(&self) -> &[Registered] {
        &self.0
    }

    pub fn lookup(&self, job: JobKind) -> Option<&Registered> {
        self.0.iter().find(|entry| entry.job() == job)
    }
}
