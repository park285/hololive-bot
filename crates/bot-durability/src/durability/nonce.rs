use std::time::Duration;

use hololive_shared::sha256::sha256;
use iris_client::webhook::{BoxError, SetOnceNonceStore};
use sqlitedb::rusqlite::params;

use super::error::{Error, Operation, TxError};
use super::{connection::Store, identity, sql};

#[derive(Clone, Debug)]
pub struct WebhookNonceStore {
    store: Store,
    budget: Option<Duration>,
}

impl WebhookNonceStore {
    pub const fn new(store: Store) -> Self {
        Self {
            store,
            budget: None,
        }
    }

    #[must_use]
    pub const fn within(mut self, budget: Duration) -> Self {
        self.budget = Some(budget);
        self
    }

    pub async fn is_duplicate(&self, key: &str, ttl: Duration) -> Result<bool, Error> {
        let ttl_ms = identity::millis("webhook nonce ttl", ttl)?;
        let digest = sha256(key.as_bytes()).to_vec();
        let store = self
            .budget
            .map_or_else(|| self.store.clone(), |budget| self.store.within(budget));
        store
            .write(move |tx, now| {
                let reserved =
                    tx.execute(sql::WEBHOOK_NONCE_RESERVE, params![digest, now, ttl_ms])? == 1;
                tx.execute(sql::WEBHOOK_NONCE_PRUNE, [now])?;
                Ok::<_, TxError>(!reserved)
            })
            .await
            .map_err(|source| Error::write(Operation::CheckNonce, None, source))
    }
}

impl SetOnceNonceStore for WebhookNonceStore {
    async fn is_duplicate(&self, key: &str, ttl: Duration) -> Result<bool, BoxError> {
        Self::is_duplicate(self, key, ttl)
            .await
            .map_err(BoxError::from)
    }
}
