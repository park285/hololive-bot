use hololive_db::postgres;

#[derive(Debug, thiserror::Error)]
pub enum Error {
    #[error("schedule poster not found")]
    NotFound,
    #[error("schedule poster revision conflict")]
    RevisionConflict,
    #[error("schedule poster notice lease lost")]
    LeaseLost,
    #[error("schedule poster state does not allow this change")]
    InvalidState,
    #[error("schedule poster week is out of range")]
    InvalidWeek,
    #[error("schedule poster member not found")]
    UnknownMember,
    #[error("schedule poster translation memo is invalid")]
    InvalidMemo,
    #[error("schedule poster korean fields are invalid: {0}")]
    InvalidKorean(&'static str),
    #[error("{0}")]
    Invalid(String),
    #[error("schedule poster image must be JPEG, PNG or WebP")]
    UnsupportedImage,
    #[error("{what}: unexpected stored value {value:?}")]
    Corrupt { what: &'static str, value: String },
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
