use hololive_db::postgres;

#[derive(Debug, thiserror::Error)]
pub enum Error {
    #[error("{action}")]
    Db {
        action: &'static str,
        #[source]
        source: postgres::Error,
    },
    #[error("fetch hololive channel photos")]
    Photos(#[source] hololive_holodex::Error),
    #[error("update photos for {failed} of {total} targets")]
    Updates { failed: usize, total: usize },
}
