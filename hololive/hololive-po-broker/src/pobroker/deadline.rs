use std::io;
use std::pin::Pin;
use std::sync::Arc;
use std::task::{Context, Poll};
use std::time::Duration;

use tokio::io::{AsyncRead, AsyncWrite, ReadBuf};
use tokio::time::{Instant, Sleep, sleep_until};

use super::OPERATION_LIMIT;
use super::reply::Delivery;

const HEADER_LIMIT: Duration = Duration::from_secs(2);

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum ReadPhase {
    Idle,
    Head {
        since: Instant,
        line: bool,
        lines: bool,
    },
    Body,
}

pub(super) struct DeadlineIo<S> {
    stream: S,
    read: ReadPhase,
    write: Option<Instant>,
    wrote: bool,
    read_timer: Pin<Box<Sleep>>,
    write_timer: Pin<Box<Sleep>>,
    delivery: Arc<Delivery>,
}

impl<S> DeadlineIo<S> {
    pub(super) fn new(stream: S, delivery: Arc<Delivery>) -> Self {
        let now = Instant::now();
        Self {
            stream,
            read: head(now),
            write: None,
            wrote: false,
            read_timer: Box::pin(sleep_until(now + HEADER_LIMIT)),
            write_timer: Box::pin(sleep_until(now + OPERATION_LIMIT)),
            delivery,
        }
    }

    fn observe(&mut self, data: &[u8]) {
        if data.is_empty() {
            return;
        }
        if matches!(self.read, ReadPhase::Idle) {
            self.read = head(Instant::now());
        }
        let ReadPhase::Head {
            since,
            mut line,
            mut lines,
        } = self.read
        else {
            return;
        };
        for byte in data {
            match byte {
                b'\n' if !line && lines => {
                    self.read = ReadPhase::Body;
                    self.write = Some(Instant::now() + OPERATION_LIMIT);
                    return;
                }
                b'\n' => {
                    lines |= line;
                    line = false;
                }
                b'\r' => {}
                _ => line = true,
            }
        }
        self.read = ReadPhase::Head { since, line, lines };
    }

    fn read_deadline(&self) -> Option<Instant> {
        match self.read {
            ReadPhase::Head { since, .. } => Some(since + HEADER_LIMIT),
            ReadPhase::Idle | ReadPhase::Body => None,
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

    const fn record_write(&mut self, bytes: usize) {
        if bytes > 0 {
            self.wrote = true;
        }
    }
}

const fn head(since: Instant) -> ReadPhase {
    ReadPhase::Head {
        since,
        line: false,
        lines: false,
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
                this.observe(&buf.filled()[before..]);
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
        let flushed = Pin::new(&mut this.stream).poll_flush(cx);
        if matches!(flushed, Poll::Ready(Ok(()))) && this.wrote {
            this.delivery.confirm();
            this.wrote = false;
            this.write = None;
            this.read = ReadPhase::Idle;
        }
        flushed
    }

    fn poll_shutdown(self: Pin<&mut Self>, cx: &mut Context<'_>) -> Poll<io::Result<()>> {
        Pin::new(&mut self.get_mut().stream).poll_shutdown(cx)
    }
}
