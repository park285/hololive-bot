use std::io;
use std::pin::Pin;
use std::sync::{Arc, Mutex, MutexGuard, PoisonError};
use std::task::{Context, Poll};
use std::time::Duration;

use tokio::io::{AsyncRead, AsyncWrite, ReadBuf};
use tokio::time::{Instant, Sleep, sleep_until};

use super::limits::OPERATION_LIMIT;
use super::reply::Delivery;

const HEADER_LIMIT: Duration = Duration::from_secs(2);

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Phase {
    Idle,
    ReadingHead { since: Instant },
    Handling,
    WritingResponse,
}

#[derive(Debug)]
struct StageState {
    phase: Phase,
}

#[derive(Debug)]
pub(super) struct ConnStage(Mutex<StageState>);

impl ConnStage {
    pub(super) fn new() -> Arc<Self> {
        Arc::new(Self(Mutex::new(StageState {
            phase: Phase::ReadingHead {
                since: Instant::now(),
            },
        })))
    }

    pub(super) fn enter_handling(&self) {
        self.lock().phase = Phase::Handling;
    }

    pub(super) fn enter_writing(&self) {
        self.lock().phase = Phase::WritingResponse;
    }

    fn lock(&self) -> MutexGuard<'_, StageState> {
        self.0.lock().unwrap_or_else(PoisonError::into_inner)
    }

    fn phase(&self) -> Phase {
        self.lock().phase
    }

    fn on_read_bytes(&self, bytes: usize) {
        if bytes == 0 {
            return;
        }
        let mut state = self.lock();
        if state.phase == Phase::Idle {
            state.phase = Phase::ReadingHead {
                since: Instant::now(),
            };
        }
    }

    fn finish_response(&self) -> bool {
        let mut state = self.lock();
        if state.phase == Phase::WritingResponse {
            state.phase = Phase::Idle;
            true
        } else {
            false
        }
    }
}

pub(super) struct DeadlineIo<S> {
    stream: S,
    stage: Arc<ConnStage>,
    write: Option<Instant>,
    wrote_response: bool,
    read_timer: Pin<Box<Sleep>>,
    write_timer: Pin<Box<Sleep>>,
    delivery: Arc<Delivery>,
}

impl<S> DeadlineIo<S> {
    pub(super) fn new(stream: S, delivery: Arc<Delivery>, stage: Arc<ConnStage>) -> Self {
        let now = Instant::now();
        Self {
            stream,
            stage,
            write: None,
            wrote_response: false,
            read_timer: Box::pin(sleep_until(now + HEADER_LIMIT)),
            write_timer: Box::pin(sleep_until(now + OPERATION_LIMIT)),
            delivery,
        }
    }

    fn read_deadline(&self) -> Option<Instant> {
        match self.stage.phase() {
            Phase::ReadingHead { since } => Some(since + HEADER_LIMIT),
            Phase::Idle | Phase::Handling | Phase::WritingResponse => None,
        }
    }

    fn arm_write_deadline(&mut self) -> Instant {
        *self
            .write
            .get_or_insert_with(|| Instant::now() + OPERATION_LIMIT)
    }

    fn read_expired(&mut self, cx: &mut Context<'_>) -> bool {
        let Some(deadline) = self.read_deadline() else {
            return false;
        };
        if self.read_timer.deadline() != deadline {
            self.read_timer.as_mut().reset(deadline);
        }
        self.read_timer.as_mut().poll(cx).is_ready()
    }

    fn write_expired(&mut self, cx: &mut Context<'_>) -> bool {
        let Some(deadline) = self.write else {
            return false;
        };
        if self.write_timer.deadline() != deadline {
            self.write_timer.as_mut().reset(deadline);
        }
        self.write_timer.as_mut().poll(cx).is_ready()
    }

    fn record_write(&mut self, bytes: usize) {
        if bytes > 0 && self.stage.phase() == Phase::WritingResponse {
            self.wrote_response = true;
        }
    }
}

fn timed_out() -> io::Error {
    io::Error::from(io::ErrorKind::TimedOut)
}

impl<S: AsyncRead + Unpin> AsyncRead for DeadlineIo<S> {
    fn poll_read(
        self: Pin<&mut Self>,
        cx: &mut Context<'_>,
        buf: &mut ReadBuf<'_>,
    ) -> Poll<io::Result<()>> {
        let this = self.get_mut();
        let before = buf.filled().len();
        match Pin::new(&mut this.stream).poll_read(cx, buf) {
            Poll::Ready(Ok(())) => {
                this.stage.on_read_bytes(buf.filled().len() - before);
                Poll::Ready(Ok(()))
            }
            Poll::Pending if this.read_expired(cx) => Poll::Ready(Err(timed_out())),
            other => other,
        }
    }
}

impl<S: AsyncWrite + Unpin> AsyncWrite for DeadlineIo<S> {
    fn poll_write(
        self: Pin<&mut Self>,
        cx: &mut Context<'_>,
        data: &[u8],
    ) -> Poll<io::Result<usize>> {
        let this = self.get_mut();
        if Instant::now() >= this.arm_write_deadline() {
            return Poll::Ready(Err(timed_out()));
        }
        match Pin::new(&mut this.stream).poll_write(cx, data) {
            Poll::Ready(Ok(written)) => {
                this.record_write(written);
                Poll::Ready(Ok(written))
            }
            Poll::Pending if this.write_expired(cx) => Poll::Ready(Err(timed_out())),
            other => other,
        }
    }

    fn poll_write_vectored(
        self: Pin<&mut Self>,
        cx: &mut Context<'_>,
        bufs: &[io::IoSlice<'_>],
    ) -> Poll<io::Result<usize>> {
        let this = self.get_mut();
        if Instant::now() >= this.arm_write_deadline() {
            return Poll::Ready(Err(timed_out()));
        }
        match Pin::new(&mut this.stream).poll_write_vectored(cx, bufs) {
            Poll::Ready(Ok(written)) => {
                this.record_write(written);
                Poll::Ready(Ok(written))
            }
            Poll::Pending if this.write_expired(cx) => Poll::Ready(Err(timed_out())),
            other => other,
        }
    }

    fn is_write_vectored(&self) -> bool {
        self.stream.is_write_vectored()
    }

    fn poll_flush(self: Pin<&mut Self>, cx: &mut Context<'_>) -> Poll<io::Result<()>> {
        let this = self.get_mut();
        if let Some(deadline) = this.write
            && Instant::now() >= deadline
        {
            return Poll::Ready(Err(timed_out()));
        }
        match Pin::new(&mut this.stream).poll_flush(cx) {
            Poll::Ready(Ok(())) => {
                if this.wrote_response && this.stage.finish_response() {
                    this.delivery.confirm();
                    this.wrote_response = false;
                }
                this.write = None;
                Poll::Ready(Ok(()))
            }
            Poll::Pending => {
                let _ = this.arm_write_deadline();
                if this.write_expired(cx) {
                    Poll::Ready(Err(timed_out()))
                } else {
                    Poll::Pending
                }
            }
            Poll::Ready(Err(error)) => Poll::Ready(Err(error)),
        }
    }

    fn poll_shutdown(self: Pin<&mut Self>, cx: &mut Context<'_>) -> Poll<io::Result<()>> {
        Pin::new(&mut self.get_mut().stream).poll_shutdown(cx)
    }
}
