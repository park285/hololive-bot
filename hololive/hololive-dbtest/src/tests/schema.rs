mod closeout;
mod constraints;
mod locks;
mod observations;
mod posters;
mod privileges;
mod provenance;
mod retention;
mod seeds;
mod triggers;
mod vocabulary;

use hololive_shared::postgres::{Error, Lease, Querier, SqlState, Statement};
use tokio_postgres::error::DbError;

use crate::TestDatabase;

async fn lease(database: &TestDatabase) -> Lease {
    database.pool().acquire().await.expect("dbtest lease")
}

fn db_error(error: &Error) -> &DbError {
    match error {
        Error::Db(source) => source
            .as_db_error()
            .unwrap_or_else(|| panic!("not a database error: {error}")),
        other => panic!("not a database error: {other}"),
    }
}

#[track_caller]
fn rejected<T>(result: Result<T, Error>, code: &SqlState, context: &str) -> DbError {
    let Err(error) = result else {
        panic!("{context}: accepted, want SQLSTATE {}", code.code());
    };
    let db = db_error(&error);
    assert_eq!(db.code(), code, "{context}: {error}");
    db.clone()
}

async fn texts(lease: &Lease, statement: &Statement) -> Vec<String> {
    lease
        .query_one(statement, &[])
        .await
        .expect("text array query")
        .get(0)
}

#[track_caller]
fn violates<T>(result: Result<T, Error>, constraint: &str, context: &str) {
    let refused = rejected(result, &SqlState::CHECK_VIOLATION, context);
    assert_eq!(refused.constraint(), Some(constraint), "{context}");
}

const FINALIZE_APPLICATIONS: Statement = Statement::asset(include_str!(
    "../../../hololive-api/src/youtube/sourceobservation/queries/write_finalize_applications.sql"
));
const PROTECTED: Statement = Statement::asset("SELECT source_observation_retention_protected($1)");

async fn finalize_live_session(lease: &Lease, observation: i64, video: &str) {
    lease
        .execute(
            &FINALIZE_APPLICATIONS,
            &[
                &observation,
                &["youtube_live_session"].as_slice(),
                &[video].as_slice(),
                &["APPLIED"].as_slice(),
            ],
        )
        .await
        .unwrap_or_else(|error| panic!("finalize {observation} for {video}: {error}"));
}

async fn protected(lease: &Lease, observation: i64) -> bool {
    lease
        .query_one(&PROTECTED, &[&observation])
        .await
        .expect("retention protection")
        .get(0)
}
