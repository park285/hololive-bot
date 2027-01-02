use std::time::SystemTime;

use hololive_db::postgres::Tx;

use super::error::Error;
use super::model::Projection;

pub trait Builder: Sync {
    fn build(
        &self,
        tx: &Tx<'_>,
        now: SystemTime,
    ) -> impl Future<Output = Result<Projection, Error>> + Send;
}
