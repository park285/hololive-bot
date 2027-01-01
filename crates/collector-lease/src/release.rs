use std::time::Duration;

use hololive_model::contracts::sourceobservation::{CollectionErrorCode, LeaseProof};

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum ReleaseReason {
    Shutdown,
    Superseded,
    RenewFailed,
}

impl ReleaseReason {
    pub const fn code(self) -> CollectionErrorCode {
        match self {
            Self::Shutdown => CollectionErrorCode::ShutdownRelease,
            Self::Superseded => CollectionErrorCode::SupersededRelease,
            Self::RenewFailed => CollectionErrorCode::RenewFailedRelease,
        }
    }
}

pub const FNV_OFFSET: u64 = 0xcbf2_9ce4_8422_2325;

pub const FNV_PRIME: u64 = 0x0000_0100_0000_01b3;

pub fn release_jitter(proof: &LeaseProof, minimum: Duration, maximum: Duration) -> Duration {
    if maximum <= minimum {
        return minimum;
    }
    let seed = format!("{}\0{}", proof.job_key, proof.fence_epoch);
    let hash = seed.bytes().fold(FNV_OFFSET, |hash, byte| {
        (hash ^ u64::from(byte)).wrapping_mul(FNV_PRIME)
    });
    let span = maximum.saturating_sub(minimum).as_nanos() + 1;
    let offset = u128::from(hash) % span;
    minimum + Duration::from_nanos(u64::try_from(offset).unwrap_or(u64::MAX))
}
