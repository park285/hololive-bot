use hololive_db::postgres::{Querier, Statement};

use crate::TestDatabase;

const CONFIRM: Statement = Statement::asset(
    "INSERT INTO youtube_collab_decisions(video_id, input_hash, model, outcome, participating)
     SELECT video_id, input_hash, 'fixture', 'decided', official || mentions FROM youtube_collab_inputs
     ON CONFLICT (video_id) DO UPDATE SET input_hash = excluded.input_hash, participating = excluded.participating",
);

pub async fn confirm_collabs(db: &TestDatabase) {
    db.pool()
        .acquire()
        .await
        .expect("fixture lease")
        .execute(&CONFIRM, &[])
        .await
        .expect("confirm fixture guests");
}
