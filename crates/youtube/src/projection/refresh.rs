use std::time::{Instant, SystemTime};

use hololive_db::postgres::{Pool, Tx};

use super::normalize::{Normalized, hash_reasons, normalize};
use super::store::{self, Current, Validity};
use super::{
    builder::Builder,
    error::{Error, Invalid},
    limits::{MAX_VALIDITY, MIN_VALIDITY},
    model::Projection,
};

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Refreshed {
    pub generation: i64,
    pub row_count: usize,
    pub sha256: String,
    pub changed: bool,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ReasonsCache {
    pub(super) generation: i64,
    pub(super) version: String,
    pub(super) hash: [u8; 32],
}

impl ReasonsCache {
    pub(super) fn matches(&self, current: &Current, hash: &[u8; 32]) -> bool {
        self.generation == current.generation
            && !self.version.is_empty()
            && self.version == current.version
            && self.hash == *hash
    }
}

#[derive(Debug)]
pub struct Refresher {
    pool: Pool,
    validity: std::time::Duration,
    reasons: Option<ReasonsCache>,
}

struct Plan<'a> {
    normalized: Normalized,
    reasons_hash: [u8; 32],
    validity: Validity,
    cache: Option<&'a ReasonsCache>,
}

impl Refresher {
    pub fn new(pool: Pool, validity: std::time::Duration) -> Result<Self, Error> {
        if !(MIN_VALIDITY..=MAX_VALIDITY).contains(&validity) {
            return Err(Error::Validity);
        }
        Ok(Self {
            pool,
            validity,
            reasons: None,
        })
    }

    pub async fn refresh(
        &mut self,
        builder: &impl Builder,
        now: SystemTime,
        deadline: Instant,
    ) -> Result<Refreshed, Error> {
        const ACTION: &str = "refresh youtube target projection";
        let cache = self.reasons.take();
        let mut lease = self
            .pool
            .acquire_until(deadline)
            .await
            .map_err(Error::query(ACTION))?;
        let tx = lease.transaction().await.map_err(Error::query(ACTION))?;
        let validity = Validity {
            valid_until: now + self.validity,
            now,
        };
        match refresh_tx(&tx, builder, validity, cache.as_ref()).await {
            Ok((refreshed, cache)) => {
                tx.commit()
                    .await
                    .map_err(Error::query("refresh youtube target projection: commit"))?;
                self.reasons = Some(cache);
                Ok(refreshed)
            }
            Err(error) => {
                if let Err(rollback) = tx.rollback().await {
                    tracing::error!(error = %rollback, "target projection rollback failed");
                }
                Err(error)
            }
        }
    }
}

async fn refresh_tx(
    tx: &Tx<'_>,
    builder: &impl Builder,
    validity: Validity,
    cache: Option<&ReasonsCache>,
) -> Result<(Refreshed, ReasonsCache), Error> {
    store::lock_guard(tx).await?;
    let projection: Projection = builder.build(tx, validity.now).await?;
    let normalized = normalize(projection)?;
    let plan = Plan {
        reasons_hash: hash_reasons(&normalized.reasons),
        normalized,
        validity,
        cache,
    };
    let current = store::lock_current(tx).await?;
    let (refreshed, version) = match current {
        Some(current) if same_projection(&current, &plan.normalized) => {
            extend_unchanged(tx, &current, &plan).await?
        }
        current => activate(tx, current.as_ref(), &plan).await?,
    };
    let cache = ReasonsCache {
        generation: refreshed.generation,
        version,
        hash: plan.reasons_hash,
    };
    Ok((refreshed, cache))
}

fn same_projection(current: &Current, normalized: &Normalized) -> bool {
    usize::try_from(current.row_count).is_ok_and(|count| count == normalized.targets.len())
        && current.sha256 == normalized.sha256
}

async fn extend_unchanged(
    tx: &Tx<'_>,
    current: &Current,
    plan: &Plan<'_>,
) -> Result<(Refreshed, String), Error> {
    let normalized = &plan.normalized;
    let eligibility_changed =
        store::extend_targets(tx, current.generation, &normalized.targets).await?;
    let skip_reasons = plan
        .cache
        .is_some_and(|cache| cache.matches(current, &plan.reasons_hash));
    let version =
        store::extend_validity(tx, current.generation, &plan.validity, eligibility_changed).await?;
    if !skip_reasons {
        store::replace_reasons_if_changed(tx, current.generation, &normalized.reasons).await?;
    }
    let refreshed = Refreshed {
        generation: current.generation,
        row_count: normalized.targets.len(),
        sha256: normalized.sha256.clone(),
        changed: false,
    };
    Ok((refreshed, version))
}

async fn activate(
    tx: &Tx<'_>,
    current: Option<&Current>,
    plan: &Plan<'_>,
) -> Result<(Refreshed, String), Error> {
    let normalized = &plan.normalized;
    let generation = store::insert_staging(
        tx,
        normalized.targets.len(),
        &normalized.sha256,
        &plan.validity,
    )
    .await?;
    let previous = current.map(|current| current.generation);
    store::insert_targets(tx, generation, previous, &normalized.targets).await?;
    store::insert_reasons(tx, generation, &normalized.reasons).await?;
    verify_staging(tx, generation, normalized).await?;
    if let Some(current) = current {
        store::retire_current(tx, current.generation).await?;
    }
    let version = store::activate_staging(tx, generation, plan.validity.now).await?;
    let refreshed = Refreshed {
        generation,
        row_count: normalized.targets.len(),
        sha256: normalized.sha256.clone(),
        changed: true,
    };
    Ok((refreshed, version))
}

async fn verify_staging(
    tx: &Tx<'_>,
    generation: i64,
    normalized: &Normalized,
) -> Result<(), Error> {
    let targets = store::load_targets(tx, generation).await?;
    let reasons = store::load_reasons(tx, generation).await?;
    let loaded = targets.len();
    let stored = normalize(Projection {
        targets,
        reasons: normalized.reasons.clone(),
    });
    let verified = stored.is_ok_and(|stored| stored.sha256 == normalized.sha256)
        && loaded == normalized.targets.len()
        && reasons == normalized.reasons;
    if verified {
        Ok(())
    } else {
        Err(Invalid::StagingVerification.into())
    }
}

#[cfg(test)]
mod tests;
