use std::time::Duration;

#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct RetentionResult {
    pub table: Option<&'static str>,
    pub failed_table: Option<&'static str>,
    pub deleted: i64,
    pub scanned: i64,
    pub traversals: i64,
    pub backlog_age: Duration,
    pub backlog_known: bool,
    pub by_table: Vec<Self>,
}
