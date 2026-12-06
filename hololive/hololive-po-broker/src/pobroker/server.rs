use std::convert::Infallible;
use std::fmt;
use std::io;
use std::mem::DropGuard;
use std::pin::pin;
use std::sync::Arc;
use std::time::Duration;

use hyper::Request;
use hyper::body::Incoming;
use hyper::server::conn::http1;
use hyper::service::service_fn;
use hyper_util::rt::{TokioIo, TokioTimer};
use rustix::io::Errno;
use tokio::io::{AsyncRead, AsyncWrite};
use tokio::net::{UnixListener, UnixStream};
use tokio::sync::{OwnedSemaphorePermit, Semaphore};
use tokio::task::JoinError;
use tokio::time::{Instant, sleep, timeout};

use super::context::Ctx;
use super::deadline::{ConnStage, DeadlineIo};
use super::reply::{Delivery, Reply, worker_failed};
use super::retirement::Cause;
use super::{Broker, ExitReason, OPERATION_LIMIT, RetireError, StartupError};

const IDLE_CONNECTION_LIMIT: Duration = Duration::from_secs(30);
const MAX_HEAD_BUFFER: usize = (8 << 10) + 4096;
const ACCEPT_BACKOFF_START: Duration = Duration::from_millis(5);
const ACCEPT_BACKOFF_LIMIT: Duration = Duration::from_secs(1);
pub(super) const MAX_CONNECTIONS: usize = 64;

#[derive(Debug)]
pub enum ServeError {
    Startup {
        error: StartupError,
        retire: Option<RetireError>,
    },
    Serve {
        accept: Option<io::Error>,
        retire: Option<RetireError>,
    },
}

impl ServeError {
    pub const fn startup(&self) -> Option<&StartupError> {
        match self {
            Self::Startup { error, .. } => Some(error),
            Self::Serve { .. } => None,
        }
    }
}

impl fmt::Display for ServeError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        let (head, retire) = match self {
            Self::Startup { error, retire } => (Some(error.to_string()), retire),
            Self::Serve { accept, retire } => (
                accept.as_ref().map(|error| format!("accept: {error}")),
                retire,
            ),
        };
        let parts: Vec<String> = head
            .into_iter()
            .chain(retire.iter().map(ToString::to_string))
            .collect();
        f.write_str(&parts.join("\n"))
    }
}

impl std::error::Error for ServeError {}

impl Broker {
    pub async fn serve(
        &self,
        listener: UnixListener,
        startup_timeout: Duration,
    ) -> Result<(), ServeError> {
        let ctx = Ctx::with_timeout(startup_timeout);
        if let Err(error) = self.initialize_worker(&ctx).await {
            self.retire(ExitReason::StartupFailed).await;
            drop(listener);
            return Err(ServeError::Startup {
                error,
                retire: self.retire_error(),
            });
        }
        let accept = self.accept_loop(&listener).await;
        drop(listener);
        self.retire(ExitReason::ListenerFailed).await;
        self.inner.connections.close();
        self.inner.connections.wait().await;
        let retire = self.retire_error();
        if accept.is_none() && retire.is_none() {
            return Ok(());
        }
        Err(ServeError::Serve { accept, retire })
    }

    async fn accept_loop(&self, listener: &UnixListener) -> Option<io::Error> {
        let slots = Arc::new(Semaphore::new(MAX_CONNECTIONS));
        let mut backoff = Duration::ZERO;
        while let Some(slot) = self.free_slot(&slots).await {
            let accepted = self.next_stream(listener).await?;
            match accepted {
                Ok(stream) => {
                    backoff = Duration::ZERO;
                    self.inner
                        .connections
                        .spawn(self.clone().holding(slot, stream));
                }
                Err(error) if temporary(&error) => {
                    backoff = (backoff * 2).clamp(ACCEPT_BACKOFF_START, ACCEPT_BACKOFF_LIMIT);
                    sleep(backoff).await;
                }
                Err(error) => return Some(error),
            }
        }
        None
    }

    async fn free_slot(&self, slots: &Arc<Semaphore>) -> Option<OwnedSemaphorePermit> {
        tokio::select! {
            biased;
            () = self.inner.closed.cancelled() => None,
            slot = Arc::clone(slots).acquire_owned() => slot.ok(),
        }
    }

    async fn next_stream(&self, listener: &UnixListener) -> Option<io::Result<UnixStream>> {
        tokio::select! {
            biased;
            () = self.inner.closed.cancelled() => None,
            accepted = listener.accept() => Some(accepted.map(|(stream, _)| stream)),
        }
    }

    async fn holding(self, slot: OwnedSemaphorePermit, stream: UnixStream) {
        self.connection(stream).await;
        drop(slot);
    }

    pub(super) async fn connection<S>(self, stream: S)
    where
        S: AsyncRead + AsyncWrite + Unpin + Send + 'static,
    {
        self.connection_with_delivery(stream, Arc::new(Delivery::default()))
            .await;
    }

    pub(super) async fn connection_with_delivery<S>(self, stream: S, delivery: Arc<Delivery>)
    where
        S: AsyncRead + AsyncWrite + Unpin + Send + 'static,
    {
        let stage = ConnStage::new();
        let broker = self.clone();
        let replies = Arc::clone(&delivery);
        let service_stage = Arc::clone(&stage);
        let service = service_fn(move |request| {
            let broker = broker.clone();
            let replies = Arc::clone(&replies);
            let stage = Arc::clone(&service_stage);
            async move {
                stage.enter_handling();
                let reply = broker.respond(request).await;
                stage.enter_writing();
                Ok::<_, Infallible>(reply.into_response(&replies))
            }
        });
        let mut builder = http1::Builder::new();
        builder
            .timer(TokioTimer::new())
            .header_read_timeout(IDLE_CONNECTION_LIMIT)
            .max_buf_size(MAX_HEAD_BUFFER)
            .title_case_headers(true);
        let io = TokioIo::new(DeadlineIo::new(stream, delivery, stage));
        let mut connection = pin!(builder.serve_connection(io, service));
        tokio::select! {
            _ = connection.as_mut() => return,
            () = self.inner.closed.cancelled() => {}
        }
        connection.as_mut().graceful_shutdown();
        let _ = timeout(OPERATION_LIMIT, connection).await;
    }

    async fn respond(self, request: Request<Incoming>) -> Reply {
        let started = Instant::now();
        let ctx = Ctx::with_timeout(OPERATION_LIMIT);
        let guard = DropGuard::new(ctx.clone(), |ctx| ctx.cancel());
        let broker = self.clone();
        let mut handler = tokio::spawn(async move { broker.handle(request, &ctx, started).await });
        tokio::select! {
            biased;
            joined = &mut handler => {
                let _ = DropGuard::dismiss(guard);
                self.settled(joined)
            }
            () = self.inner.closed.cancelled() => {
                drop(guard);
                handler.abort();
                self.settled(handler.await)
            }
        }
    }

    fn settled(&self, joined: Result<Reply, JoinError>) -> Reply {
        match joined {
            Ok(reply) => reply,
            Err(error) if error.is_panic() => self.worker_failure(Cause::Worker),
            Err(_) => worker_failed(),
        }
    }
}

fn temporary(error: &io::Error) -> bool {
    Errno::from_io_error(error).is_some_and(|errno| {
        [
            Errno::INTR,
            Errno::MFILE,
            Errno::NFILE,
            Errno::CONNRESET,
            Errno::CONNABORTED,
            Errno::AGAIN,
            Errno::TIMEDOUT,
        ]
        .contains(&errno)
    })
}
