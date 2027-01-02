use std::path::{Path, PathBuf};

use envutil::Env;
use sqlitedb::DbPath;

mod commands;
mod connection;
mod convert;
mod error;
#[cfg(any(test, feature = "test-support"))]
pub mod fixture;
mod identity;
mod images;
mod inbox;
mod ledger;
mod nonce;
mod outbox;
mod queue;
mod sql;
#[cfg(test)]
mod tests;

pub use commands::{
    CommandExecutionRepository, CommandExecutionState, CommandExecutionStatus, CommandOutcome,
    WebhookClaim,
};
pub use error::{Error, Invalid, Operation, StorePathError};
pub use identity::{MESSAGE_IDENTITY_PREFIX, message_identity};
pub use images::{ImageDigest, ImageType, OfficialImageRepository, PublishedImage, StoredImage};
pub use inbox::{
    InboxClaim, InboxFailure, InboxMessage, InboxReclaim, InboxRelease, InboxReleaseOutcome,
    InboxRepository,
};
pub use ledger::{DurableLedgerMaintenance, DurableLedgerRepository};
pub use nonce::WebhookNonceStore;
pub(crate) use outbox::ManualReviewDelivery;
pub use outbox::{
    HandoffStatus, IrisAvailability, MANUAL_REPLAY_CUTOFF, ManualReviewOutcome, ManualReviewRow,
    OperatorDecision, ReplyAcceptance, ReplyClaimStep, ReplyHandoffClaim, ReplyHandoffSettlement,
    ReplyInsertOutcome, ReplyOutboxClaim, ReplyOutboxEntry, ReplyOutboxManualReviewStats,
    ReplyOutboxReclaim, ReplyOutboxRepository, ReplyOutboxSettlement, ReplyPolicy, SubmitStatus,
};
pub use sqlitedb::{Priority, WriteOptions};

pub use connection::Store;
#[cfg(test)]
pub(crate) use error::TxError;
pub use queue::ReadyQueueSnapshot;

pub const STORE_PATH_ENV: &str = "BOT_DURABLE_STORE_PATH";

const OFFICIAL_IMAGES_FILE: &str = "kakao-official-images.db";

pub fn store_path(env: &Env) -> Result<PathBuf, StorePathError> {
    let path = match env.require(STORE_PATH_ENV) {
        Ok(path) => path.to_owned(),
        Err(envutil::Error::Missing { .. }) => String::new(),
        Err(error) => return Err(StorePathError::Env(error)),
    };
    DbPath::try_from(Path::new(&path))
        .map(PathBuf::from)
        .map_err(|_| StorePathError::NotCleanAbsolute(path))
}

pub fn official_images_path(store_path: &Path) -> PathBuf {
    store_path.with_file_name(OFFICIAL_IMAGES_FILE)
}
