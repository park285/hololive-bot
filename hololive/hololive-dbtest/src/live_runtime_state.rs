use hololive_shared::postgres::{Pool, Querier, Statement};

const REFRESH_ALL: Statement =
    Statement::asset(include_str!("queries/refresh_all_live_runtime_state.sql"));

pub async fn refresh_all_live_runtime_state(pool: &Pool) {
    let lease = pool
        .acquire()
        .await
        .unwrap_or_else(|error| panic!("dbtest: acquire live runtime state refresh: {error}"));
    refresh_all_live_runtime_state_in(&lease).await;
}

pub async fn refresh_all_live_runtime_state_in(querier: &impl Querier) {
    querier
        .execute(&REFRESH_ALL, &[])
        .await
        .unwrap_or_else(|error| panic!("dbtest: refresh all live runtime state: {error}"));
}
