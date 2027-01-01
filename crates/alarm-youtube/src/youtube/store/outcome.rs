use super::super::resolver::InvariantReason;
use super::apply::ApplyResult;

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Blocked {
    pub key_hash: String,
    pub reason: InvariantReason,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Applied<T> {
    pub value: T,
    pub result: ApplyResult,
}
