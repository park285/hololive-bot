use std::path::{Component, Path, PathBuf};
use std::sync::Arc;

use templates::{RenderRequest, Scope};
use templates_sqlite::{Snapshot, SnapshotPublisher, SqliteStore};

use super::context::Context;
use super::engine::{self, Invalid, RenderError};
use super::reader::{Reader, validate_snapshot};
use super::{
    key::{Format, TemplateKey},
    strings,
};
use crate::messagestrings::{self, MessageStrings};

pub const SNAPSHOT_DIR_ENV: &str = "HOLOLIVE_TEMPLATE_SNAPSHOT_DIR";

pub fn snapshot_directory(path: Option<PathBuf>) -> Result<PathBuf, templates_sqlite::Error> {
    let path = path.unwrap_or_else(|| PathBuf::from("/app/template-snapshots"));
    if !path.is_absolute()
        || path.file_name().is_none()
        || path.components().any(|c| c == Component::ParentDir)
    {
        return Err(templates_sqlite::Error::SnapshotDirectory);
    }
    Ok(path)
}

#[derive(Clone, Debug, thiserror::Error)]
pub enum Error {
    #[error("context type does not render template {key}")]
    ContextMismatch { key: TemplateKey },
    #[error("template not found: {key}")]
    NotFound { key: TemplateKey },
    #[error("template {key}: {source}")]
    Invalid {
        key: TemplateKey,
        #[source]
        source: Arc<Invalid>,
    },
    #[error("render template {key}: {source}")]
    Render {
        key: TemplateKey,
        #[source]
        source: Arc<RenderError>,
    },
    #[error("template render task failed")]
    Task(#[source] Arc<tokio::task::JoinError>),
}

fn render_error(key: TemplateKey, source: templates::Error) -> Error {
    match source {
        templates::Error::Template {
            problem: templates::Problem::UnknownKey,
            ..
        } => Error::NotFound { key },
        other => Error::Render {
            key,
            source: Arc::new(other.into()),
        },
    }
}

#[derive(Clone, Debug)]
pub struct Request {
    key: TemplateKey,
    message: RenderRequest,
}

impl From<&Self> for Request {
    fn from(request: &Self) -> Self {
        request.clone()
    }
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
        let message = RenderRequest::new(
            engine::key(key, format),
            Scope::Channel(channel_id.to_owned()),
            context,
        )
        .map_err(|error| render_error(key, error))?;
        Ok(Self { key, message })
    }
}

#[derive(Clone, Debug)]
enum Source {
    Published(Arc<Reader>),
    Pinned(Arc<Snapshot>),
}

#[derive(Clone, Debug)]
pub struct Renderer {
    source: Source,
}

impl Renderer {
    pub async fn open_owner(
        path: &Path,
        directory: &Path,
    ) -> Result<SqliteStore, templates_sqlite::Error> {
        let publisher = SnapshotPublisher::open(directory).await?;
        let store = SqliteStore::open(path, engine::contract()?).await?;
        let result = async {
            validate_snapshot(store.snapshot()).await?;
            store.attach_publisher(publisher).await
        }
        .await;
        if let Err(error) = result {
            store.close().await?;
            return Err(error);
        }
        Ok(store)
    }

    pub async fn reader(directory: &Path) -> Result<Self, templates_sqlite::Error> {
        let reader = Reader::open(directory).await?;
        Ok(Self {
            source: Source::Published(reader),
        })
    }

    pub const fn new(snapshot: Arc<Snapshot>) -> Self {
        Self {
            source: Source::Pinned(snapshot),
        }
    }

    pub fn snapshot(&self) -> Arc<Snapshot> {
        match &self.source {
            Source::Published(reader) => reader.snapshot(),
            Source::Pinned(snapshot) => Arc::clone(snapshot),
        }
    }

    pub fn refresh_failures(&self) -> u64 {
        match &self.source {
            Source::Published(reader) => reader.refresh_failures(),
            Source::Pinned(_) => 0,
        }
    }

    pub async fn refresh(&self) -> Result<i64, templates_sqlite::Error> {
        match &self.source {
            Source::Published(reader) => reader.refresh().await,
            Source::Pinned(snapshot) => Ok(snapshot.generation),
        }
    }

    pub fn literal(&self, key: messagestrings::Key) -> Result<String, messagestrings::Error> {
        Ok(self
            .snapshot()
            .for_channel("", "ko", "plain")
            .render_key(&key.to_string(), &())?)
    }

    pub fn strings(&self) -> Result<MessageStrings, templates::Error> {
        let snapshot = self.snapshot();
        let view = snapshot.for_channel("", "ko", "plain");
        let mut entries = Vec::with_capacity(strings::KEYS.len());
        for &key in strings::KEYS {
            let (namespace, name) = key.split_once('/').expect("namespaced message key");
            entries.push((
                namespace.to_owned(),
                name.to_owned(),
                view.render_key(key, &())?,
            ));
        }
        Ok(MessageStrings::from_entries(entries))
    }

    pub async fn render(&self, request: impl Into<Request> + Send) -> Result<String, Error> {
        self.render_batch([request.into()])
            .await?
            .pop()
            .expect("one result per template request")
    }

    pub async fn render_batch(
        &self,
        requests: impl IntoIterator<Item = impl Into<Request>> + Send,
    ) -> Result<Vec<Result<String, Error>>, Error> {
        let (keys, messages): (Vec<_>, Vec<_>) = requests
            .into_iter()
            .map(|request| {
                let request: Request = request.into();
                (request.key, request.message)
            })
            .unzip();
        if messages.is_empty() {
            return Ok(Vec::new());
        }
        let snapshot = self.snapshot();
        let results = tokio::task::spawn_blocking(move || snapshot.render_batch(&messages))
            .await
            .map_err(|error| Error::Task(Arc::new(error)))?;
        Ok(results
            .into_iter()
            .zip(keys)
            .map(|(result, key)| result.map_err(|error| render_error(key, error)))
            .collect())
    }
}
