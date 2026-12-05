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
enum Phase {
    Head {
        since: Instant,
        line: bool,
        lines: bool,
    },
    Body {
        write_until: Instant,
        replied: bool,
    },
}

pub(super) struct DeadlineIo<S> {
    stream: S,
    phase: Phase,
    timer: Pin<Box<Sleep>>,
    delivery: Arc<Delivery>,
}

impl<S> DeadlineIo<S> {
    pub(super) fn new(stream: S, delivery: Arc<Delivery>) -> Self {
        let now = Instant::now();
        Self {
            stream,
            phase: head(now),
            timer: Box::pin(sleep_until(now + HEADER_LIMIT)),
            delivery,
        }
    }

    fn observe(&mut self, data: &[u8]) {
        if data.is_empty() {
            return;
        }
        if matches!(self.phase, Phase::Body { replied: true, .. }) {
            self.phase = head(Instant::now());
        }
        let Phase::Head {
            since,
            mut line,
            mut lines,
        } = self.phase
        else {
            return;
        };
        for byte in data {
            match byte {
                b'\n' if !line && lines => {
                    self.phase = Phase::Body {
                        write_until: Instant::now() + OPERATION_LIMIT,
                        replied: false,
                    };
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
        self.phase = Phase::Head { since, line, lines };
    }

    fn deadline(&self, writing: bool) -> Option<Instant> {
        match self.phase {
            Phase::Head { since, .. } if !writing => Some(since + HEADER_LIMIT),
            Phase::Body { write_until, .. } if writing => Some(write_until),
            _ => None,
        }
    }

    fn expired(&mut self, cx: &mut Context<'_>, writing: bool) -> bool {
        let Some(deadline) = self.deadline(writing) else {
            return false;
        };
        if self.timer.deadline() != deadline {
            self.timer.as_mut().reset(deadline);
        }
        self.timer.as_mut().poll(cx).is_ready()
    }

    const fn wrote(&mut self) {
        if let Phase::Body { replied, .. } = &mut self.phase {
            *replied = true;
        }
    }
}

const fn head(since: Instant) -> Phase {
    Phase::Head {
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
            Poll::Pending if this.expired(cx, false) => Poll::Ready(Err(timed_out())),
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
        if this
            .deadline(true)
            .is_some_and(|deadline| Instant::now() >= deadline)
        {
            return Poll::Ready(Err(timed_out()));
        }
        match Pin::new(&mut this.stream).poll_write(cx, data) {
            Poll::Ready(Ok(written)) => {
                this.wrote();
                Poll::Ready(Ok(written))
            }
            Poll::Pending if this.expired(cx, true) => Poll::Ready(Err(timed_out())),
            other => other,
        }
    }

    fn poll_write_vectored(
        self: Pin<&mut Self>,
        cx: &mut Context<'_>,
        bufs: &[io::IoSlice<'_>],
    ) -> Poll<io::Result<usize>> {
        let this = self.get_mut();
        if this
            .deadline(true)
            .is_some_and(|deadline| Instant::now() >= deadline)
        {
            return Poll::Ready(Err(timed_out()));
        }
        match Pin::new(&mut this.stream).poll_write_vectored(cx, bufs) {
            Poll::Ready(Ok(written)) => {
                this.wrote();
                Poll::Ready(Ok(written))
            }
            Poll::Pending if this.expired(cx, true) => Poll::Ready(Err(timed_out())),
            other => other,
        }
    }

    fn is_write_vectored(&self) -> bool {
        self.stream.is_write_vectored()
    }

    fn poll_flush(self: Pin<&mut Self>, cx: &mut Context<'_>) -> Poll<io::Result<()>> {
        let this = self.get_mut();
        let flushed = Pin::new(&mut this.stream).poll_flush(cx);
        if matches!(flushed, Poll::Ready(Ok(()))) {
            this.delivery.confirm();
        }
        flushed
    }

    fn poll_shutdown(self: Pin<&mut Self>, cx: &mut Context<'_>) -> Poll<io::Result<()>> {
        Pin::new(&mut self.get_mut().stream).poll_shutdown(cx)
    }
}
