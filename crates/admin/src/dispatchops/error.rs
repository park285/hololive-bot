use hololive_db::postgres::{self, SqlState};

#[derive(Debug, thiserror::Error)]
pub enum Error {
    #[error("invalid dispatch operation input")]
    InvalidInput,
    #[error("dispatch delivery not found")]
    NotFound,
    #[error("dispatch delivery changed or cannot be replayed")]
    Conflict,
    #[error("{action}")]
    Db {
        action: &'static str,
        #[source]
        source: postgres::Error,
    },
}

pub(super) const fn db(action: &'static str) -> impl FnOnce(postgres::Error) -> Error {
    move |source| Error::Db { action, source }
}

pub(super) fn contended(action: &'static str) -> impl FnOnce(postgres::Error) -> Error {
    move |source| {
        if matches!(
            source.code(),
            Some(&SqlState::T_R_SERIALIZATION_FAILURE | &SqlState::T_R_DEADLOCK_DETECTED)
        ) {
            Error::Conflict
        } else {
            Error::Db { action, source }
        }
    }
}
