use std::sync::atomic::{AtomicU64, Ordering};
use std::time::Duration;

use hololive_shared::metrics::{Families, Metric};
use tokio::time::Instant;

use redis::aio::ConnectionManager;

use super::{Error, Valkey, command};

const GUARD_TTL_SECONDS: u64 = 3;
const QUEUE_TTL_SECONDS: u64 = 5;
const SIGNAL_TIMEOUT: Duration = Duration::from_millis(500);
const SIGNALS: Metric<'static> = Metric::counter(
    "hololive_delivery_wakeup_signals_total",
    "Delivery wakeup signals by channel and result (sent, suppressed, failed, expire_failed).",
);

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Channel {
    pub name: &'static str,
    pub queue: &'static str,
    pub guard: &'static str,
}

pub const YOUTUBE_DELIVERY: Channel = Channel {
    name: "youtube_delivery",
    queue: "youtube:delivery:wakeup",
    guard: "youtube:delivery:wakeup:guard",
};

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Signal {
    Sent,
    Suppressed,
    Failed,
    ExpireFailed,
}

impl Signal {
    const ALL: [Self; 4] = [
        Self::Sent,
        Self::Suppressed,
        Self::Failed,
        Self::ExpireFailed,
    ];

    const fn label(self) -> &'static str {
        match self {
            Self::Sent => "sent",
            Self::Suppressed => "suppressed",
            Self::Failed => "failed",
            Self::ExpireFailed => "expire_failed",
        }
    }
}

pub struct Signaler {
    connection: ConnectionManager,
    channel: Channel,
    counts: [AtomicU64; 4],
}

impl Signaler {
    pub fn new(valkey: &Valkey, channel: Channel) -> Self {
        Self {
            connection: valkey.connection(),
            channel,
            counts: Default::default(),
        }
    }

    pub async fn signal(&self) {
        let deadline = Instant::now() + SIGNAL_TIMEOUT;
        let mut connection = self.connection.clone();
        let mut guard = redis::cmd("SET");
        guard
            .arg(self.channel.guard)
            .arg("1")
            .arg("NX")
            .arg("EX")
            .arg(GUARD_TTL_SECONDS);
        let guarded = guard.query_async::<Option<String>>(&mut connection);
        match within(deadline, "acquire wakeup guard", guarded).await {
            Ok(Some(_)) => {}
            Ok(None) => return self.observe(Signal::Suppressed),
            Err(error) => return self.fail(Signal::Failed, &error),
        }
        let mut push = redis::cmd("LPUSH");
        push.arg(self.channel.queue).arg("1");
        let pushed = push.query_async::<i64>(&mut connection);
        if let Err(error) = within(deadline, "push wakeup", pushed).await {
            return self.fail(Signal::Failed, &error);
        }
        self.observe(Signal::Sent);
        let mut expire = redis::cmd("EXPIRE");
        expire.arg(self.channel.queue).arg(QUEUE_TTL_SECONDS);
        let expired = expire.query_async::<i64>(&mut connection);
        if let Err(error) = within(deadline, "expire wakeup", expired).await {
            self.fail(Signal::ExpireFailed, &error);
        }
    }

    pub fn count(&self, signal: Signal) -> u64 {
        self.counts[signal as usize].load(Ordering::Relaxed)
    }

    pub fn export(&self, families: &mut Families) {
        for signal in Signal::ALL {
            families.add_count(
                SIGNALS,
                &[("channel", self.channel.name), ("result", signal.label())],
                self.count(signal),
            );
        }
    }

    fn observe(&self, signal: Signal) {
        self.counts[signal as usize].fetch_add(1, Ordering::Relaxed);
    }

    fn fail(&self, signal: Signal, error: &Error) {
        self.observe(signal);
        tracing::warn!(
            channel = self.channel.name,
            result = signal.label(),
            %error,
            "Delivery wakeup signal failed; consumer polling will pick up the committed rows"
        );
    }
}

async fn within<T>(
    deadline: Instant,
    operation: &'static str,
    reply: impl Future<Output = redis::RedisResult<T>>,
) -> Result<T, Error> {
    tokio::time::timeout_at(deadline, reply)
        .await
        .map_err(|_| Error::Reply {
            operation,
            detail: format!("no reply within {SIGNAL_TIMEOUT:?}"),
        })?
        .map_err(command(operation))
}
