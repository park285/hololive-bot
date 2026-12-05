use std::time::Duration;

use redis::AsyncConnectionConfig;
use redis::aio::MultiplexedConnection;
use tokio::sync::Mutex;

use super::{DIAL_TIMEOUT, Error, RESPONSE_TIMEOUT, command};

const SHORTEST_WAIT: Duration = Duration::from_millis(1);

pub struct Queue {
    client: redis::Client,
    connection: Mutex<Option<MultiplexedConnection>>,
}

impl Queue {
    pub(super) fn new(client: redis::Client) -> Self {
        Self {
            client,
            connection: Mutex::new(None),
        }
    }

    pub async fn pop_wait(&self, queue: &str, wait: Duration) -> Result<Option<String>, Error> {
        let mut slot = self.connection.lock().await;
        let connection = match slot.as_mut() {
            Some(connection) => connection,
            None => slot.insert(self.open().await?),
        };
        let wait = wait.max(SHORTEST_WAIT);
        let popped = tokio::time::timeout(
            wait + RESPONSE_TIMEOUT,
            redis::cmd("BRPOP")
                .arg(queue)
                .arg(wait.as_secs_f64())
                .query_async::<Option<(String, String)>>(connection),
        )
        .await;
        match popped {
            Ok(Ok(popped)) => Ok(popped.map(|(_, value)| value)),
            Ok(Err(source)) => {
                *slot = None;
                Err(command("wait for queue")(source))
            }
            Err(_) => {
                *slot = None;
                Err(Error::Reply {
                    operation: "wait for queue",
                    detail: format!("no reply within {:?}", wait + RESPONSE_TIMEOUT),
                })
            }
        }
    }

    async fn open(&self) -> Result<MultiplexedConnection, Error> {
        let config = AsyncConnectionConfig::new()
            .set_connection_timeout(Some(DIAL_TIMEOUT))
            .set_response_timeout(None);
        self.client
            .get_multiplexed_async_connection_with_config(&config)
            .await
            .map_err(Error::Connect)
    }
}
