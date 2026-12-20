use std::sync::Arc;

use hololive_shared::coordination::{Limiter, SharedState};

#[derive(Clone)]
pub struct Coordination {
    pub limiter: Arc<dyn Limiter>,
    pub state: Arc<dyn SharedState>,
}
