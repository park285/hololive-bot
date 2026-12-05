use std::collections::HashMap;
use std::fmt;
use std::sync::{Arc, Mutex, MutexGuard, PoisonError};
use std::time::{Duration, Instant};

use minijinja::Value;
use minijinja::value::Serde;

use super::context::Context;
use super::engine::{Compiled, Invalid, RenderError};
use super::{Format, TemplateKey};
use crate::postgres::{self, Lease, Pool, Querier, Row, Statement};

const RESOLVE: Statement = Statement::asset(include_str!("queries/resolve.sql"));
const RESOLVE_BATCH: Statement = Statement::asset(include_str!("queries/resolve_batch.sql"));
const LOAD: Statement = Statement::asset(include_str!("queries/load.sql"));

const LOAD_TIMEOUT: Duration = Duration::from_secs(5);
const RESOLVE_ATTEMPTS: usize = 2;
const CACHE_CAPACITY: usize = 256;

#[derive(Clone, Debug)]
pub enum Error {
    ContextMismatch {
        key: TemplateKey,
    },
    NotFound {
        key: TemplateKey,
    },
    SourceChanged {
        key: TemplateKey,
    },
    Query(Arc<postgres::Error>),
    Invalid {
        key: TemplateKey,
        source: Arc<Invalid>,
    },
    Render {
        key: TemplateKey,
        source: Arc<RenderError>,
    },
}

impl fmt::Display for Error {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::ContextMismatch { key } => {
                write!(f, "context type does not render template {key}")
            }
            Self::NotFound { key } => write!(f, "template not found in database: {key}"),
            Self::SourceChanged { key } => write!(
                f,
                "template {key} source changed after {RESOLVE_ATTEMPTS} attempts"
            ),
            Self::Query(source) => write!(f, "query template: {source}"),
            Self::Invalid { key, source } => write!(f, "template {key}: {source}"),
            Self::Render { key, source } => write!(f, "render template {key}: {source}"),
        }
    }
}

impl std::error::Error for Error {
    fn source(&self) -> Option<&(dyn std::error::Error + 'static)> {
        match self {
            Self::Query(source) => Some(source.as_ref()),
            Self::Invalid { source, .. } => Some(source.as_ref()),
            Self::Render { source, .. } => Some(source.as_ref()),
            Self::ContextMismatch { .. } | Self::NotFound { .. } | Self::SourceChanged { .. } => {
                None
            }
        }
    }
}

fn query(source: postgres::Error) -> Error {
    Error::Query(Arc::new(source))
}

#[derive(Clone, Debug, PartialEq, Eq, Hash)]
struct Selector {
    key: TemplateKey,
    channel_id: String,
    format: Format,
}

#[derive(Clone, Debug)]
pub struct Request {
    selector: Selector,
    context: Value,
}

impl Request {
    pub fn new<C: Context>(
        key: TemplateKey,
        channel_id: &str,
        format: Format,
        context: &C,
    ) -> Result<Self, Error> {
        if !C::KEYS.contains(&key) {
            return Err(Error::ContextMismatch { key });
        }
        Ok(Self {
            selector: Selector {
                key,
                channel_id: channel_id.to_owned(),
                format,
            },
            context: Value::from(Serde(context)),
        })
    }
}

#[derive(Clone, Debug, PartialEq, Eq, Hash)]
struct Revision {
    key: TemplateKey,
    channel_id: String,
    id: i64,
    row_version: i64,
}

impl Revision {
    fn from_row(key: TemplateKey, row: &Row, offset: usize) -> Result<Self, Error> {
        Ok(Self {
            key,
            id: column(row, offset)?,
            row_version: column(row, offset + 1)?,
            channel_id: column(row, offset + 2)?,
        })
    }
}

fn column<'a, T: postgres::FromSql<'a>>(row: &'a Row, index: usize) -> Result<T, Error> {
    row.try_get(index)
        .map_err(|source| query(postgres::Error::Db(source)))
}

#[derive(Debug)]
struct Entry {
    template: Arc<Compiled>,
    stored: u64,
}

#[derive(Debug, Default)]
struct Cache {
    entries: HashMap<Revision, Entry>,
    clock: u64,
}

impl Cache {
    fn get(&self, revision: &Revision) -> Option<Arc<Compiled>> {
        self.entries
            .get(revision)
            .map(|entry| Arc::clone(&entry.template))
    }

    fn insert(&mut self, revision: Revision, template: Arc<Compiled>) {
        if !self.entries.contains_key(&revision) && self.entries.len() >= CACHE_CAPACITY {
            self.evict_oldest();
        }
        self.clock += 1;
        let stored = self.clock;
        self.entries.insert(revision, Entry { template, stored });
    }

    fn evict_oldest(&mut self) {
        let oldest = self
            .entries
            .iter()
            .min_by_key(|(_, entry)| entry.stored)
            .map(|(revision, _)| revision.clone());
        if let Some(oldest) = oldest {
            self.entries.remove(&oldest);
        }
    }
}

type Lookups = HashMap<Selector, Result<Arc<Compiled>, Error>>;

#[derive(Debug)]
pub struct Renderer {
    pool: Pool,
    cache: Mutex<Cache>,
}

impl Renderer {
    pub fn new(pool: Pool) -> Self {
        Self {
            pool,
            cache: Mutex::new(Cache::default()),
        }
    }

    pub async fn render(&self, request: &Request) -> Result<String, Error> {
        let lease = self.lease().await?;
        let template = self.resolve_one(&lease, &request.selector).await?;
        render(&template, request)
    }

    pub async fn render_batch(
        &self,
        requests: &[Request],
    ) -> Result<Vec<Result<String, Error>>, Error> {
        if requests.is_empty() {
            return Ok(Vec::new());
        }
        let lease = self.lease().await?;
        let lookups = self.resolve_many(&lease, requests).await?;
        Ok(requests
            .iter()
            .map(|request| {
                let template =
                    lookups
                        .get(&request.selector)
                        .cloned()
                        .unwrap_or(Err(Error::NotFound {
                            key: request.selector.key,
                        }))?;
                render(&template, request)
            })
            .collect())
    }

    async fn lease(&self) -> Result<Lease, Error> {
        self.pool
            .acquire_until(Instant::now() + LOAD_TIMEOUT)
            .await
            .map_err(query)
    }

    async fn resolve_one(
        &self,
        lease: &Lease,
        selector: &Selector,
    ) -> Result<Arc<Compiled>, Error> {
        for _ in 0..RESOLVE_ATTEMPTS {
            let row = lease
                .query_opt(
                    &RESOLVE,
                    &[
                        &selector.key.as_str(),
                        &selector.channel_id,
                        &selector.format.as_str(),
                    ],
                )
                .await
                .map_err(query)?
                .ok_or(Error::NotFound { key: selector.key })?;
            let revision = Revision::from_row(selector.key, &row, 0)?;
            if let Some(template) = self.fetch(lease, revision).await? {
                return Ok(template);
            }
        }
        Err(Error::SourceChanged { key: selector.key })
    }

    async fn resolve_many(&self, lease: &Lease, requests: &[Request]) -> Result<Lookups, Error> {
        let mut pending = distinct(requests);
        let mut lookups = Lookups::new();
        for _ in 0..RESOLVE_ATTEMPTS {
            if pending.is_empty() {
                break;
            }
            pending = self.attempt(lease, pending, &mut lookups).await?;
        }
        for selector in pending {
            let key = selector.key;
            lookups.insert(selector, Err(Error::SourceChanged { key }));
        }
        Ok(lookups)
    }

    async fn attempt(
        &self,
        lease: &Lease,
        pending: Vec<Selector>,
        lookups: &mut Lookups,
    ) -> Result<Vec<Selector>, Error> {
        let revisions = resolve_batch(lease, &pending).await?;
        let mut changed = Vec::new();
        for (selector, revision) in pending.into_iter().zip(revisions) {
            let outcome = match revision {
                Some(revision) => self.fetch(lease, revision).await,
                None => Err(Error::NotFound { key: selector.key }),
            };
            match outcome {
                Ok(None) => changed.push(selector),
                Ok(Some(template)) => drop(lookups.insert(selector, Ok(template))),
                Err(error) => drop(lookups.insert(selector, Err(error))),
            }
        }
        Ok(changed)
    }

    async fn fetch(
        &self,
        lease: &Lease,
        mut revision: Revision,
    ) -> Result<Option<Arc<Compiled>>, Error> {
        let cached = self.cache().get(&revision);
        if cached.is_some() {
            return Ok(cached);
        }
        let Some(row) = lease
            .query_opt(
                &LOAD,
                &[&revision.id, &revision.key.as_str(), &revision.channel_id],
            )
            .await
            .map_err(query)?
        else {
            return Ok(None);
        };
        let body: String = column(&row, 0)?;
        revision.row_version = column(&row, 1)?;
        let template = Arc::new(Compiled::new(body).map_err(|source| Error::Invalid {
            key: revision.key,
            source: Arc::new(source),
        })?);
        self.cache().insert(revision, Arc::clone(&template));
        Ok(Some(template))
    }

    fn cache(&self) -> MutexGuard<'_, Cache> {
        self.cache.lock().unwrap_or_else(PoisonError::into_inner)
    }
}

fn distinct(requests: &[Request]) -> Vec<Selector> {
    let mut selectors: Vec<Selector> = Vec::new();
    for request in requests {
        if !selectors.contains(&request.selector) {
            selectors.push(request.selector.clone());
        }
    }
    selectors
}

async fn resolve_batch(
    lease: &Lease,
    selectors: &[Selector],
) -> Result<Vec<Option<Revision>>, Error> {
    let keys: Vec<&str> = selectors
        .iter()
        .map(|selector| selector.key.as_str())
        .collect();
    let channels: Vec<&str> = selectors
        .iter()
        .map(|selector| selector.channel_id.as_str())
        .collect();
    let formats: Vec<&str> = selectors
        .iter()
        .map(|selector| selector.format.as_str())
        .collect();
    let rows = lease
        .query(&RESOLVE_BATCH, &[&keys, &channels, &formats])
        .await
        .map_err(query)?;
    let mut revisions = vec![None; selectors.len()];
    for row in rows {
        let ordinality: i64 = column(&row, 0)?;
        let slot = usize::try_from(ordinality - 1)
            .ok()
            .and_then(|index| revisions.get_mut(index).zip(selectors.get(index)));
        if let Some((slot, selector)) = slot {
            *slot = Some(Revision::from_row(selector.key, &row, 1)?);
        }
    }
    Ok(revisions)
}

fn render(template: &Compiled, request: &Request) -> Result<String, Error> {
    template
        .render(&request.context)
        .map_err(|source| Error::Render {
            key: request.selector.key,
            source: Arc::new(source),
        })
}
