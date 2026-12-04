use std::convert::Infallible;
use std::fmt;
use std::io;
use std::pin::pin;
use std::time::Duration;

use hyper::body::Incoming;
use hyper::server::conn::http1;
use hyper::service::service_fn;
use hyper::{Request, Response};
use hyper_util::rt::{TokioIo, TokioTimer};
use rustix::io::Errno;
use tokio::io::{AsyncRead, AsyncWrite};
use tokio::net::UnixListener;
use tokio::time::{Instant, sleep, timeout};

use super::context::{CancelOnDrop, Ctx};
use super::deadline::DeadlineIo;
use super::reply::{ReplyBody, worker_failed};
use super::{Broker, ExitReason, OPERATION_LIMIT, RetireError, StartupError};

const IDLE_CONNECTION_LIMIT: Duration = Duration::from_secs(30);
const MAX_HEAD_BUFFER: usize = (8 << 10) + 4096;
const ACCEPT_BACKOFF_START: Duration = Duration::from_millis(5);
const ACCEPT_BACKOFF_LIMIT: Duration = Duration::from_secs(1);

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
        let mut backoff = Duration::ZERO;
        loop {
            let accepted = tokio::select! {
                biased;
                () = self.inner.closed.cancelled() => return None,
                accepted = listener.accept() => accepted,
            };
            match accepted {
                Ok((stream, _)) => {
                    backoff = Duration::ZERO;
                    self.inner
                        .connections
                        .spawn(self.clone().connection(stream));
                }
                Err(error) if temporary(&error) => {
                    backoff = (backoff * 2).clamp(ACCEPT_BACKOFF_START, ACCEPT_BACKOFF_LIMIT);
                    sleep(backoff).await;
                }
                Err(error) => return Some(error),
            }
        }
    }

    pub(super) async fn connection<S>(self, stream: S)
    where
        S: AsyncRead + AsyncWrite + Unpin + Send + 'static,
    {
        let broker = self.clone();
        let service = service_fn(move |request| {
            let broker = broker.clone();
            async move { Ok::<_, Infallible>(broker.respond(request).await) }
        });
        let mut builder = http1::Builder::new();
        builder
            .timer(TokioTimer::new())
            .header_read_timeout(IDLE_CONNECTION_LIMIT)
            .max_buf_size(MAX_HEAD_BUFFER)
            .title_case_headers(true);
        let mut connection =
            pin!(builder.serve_connection(TokioIo::new(DeadlineIo::new(stream)), service));
        tokio::select! {
            _ = connection.as_mut() => return,
            () = self.inner.closed.cancelled() => {}
        }
        connection.as_mut().graceful_shutdown();
        let _ = timeout(OPERATION_LIMIT, connection).await;
    }

    async fn respond(self, request: Request<Incoming>) -> Response<ReplyBody> {
        let started = Instant::now();
        let ctx = Ctx::with_timeout(OPERATION_LIMIT);
        let guard = CancelOnDrop::new(ctx.clone());
        let broker = self.clone();
        let handler = tokio::spawn(async move { broker.handle(request, &ctx, started).await });
        let reply = tokio::select! {
            biased;
            joined = handler => match joined {
                Ok(reply) => reply,
                Err(error) => std::panic::resume_unwind(error.into_panic()),
            },
            () = self.inner.closed.cancelled() => worker_failed(),
        };
        guard.disarm();
        reply.into_response()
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
