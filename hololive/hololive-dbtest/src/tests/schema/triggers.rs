use hololive_db::postgres::{Querier, Statement};

use super::lease;
use crate::TestDatabase;

const RETIRED_RELATIONS: Statement = Statement::asset(
    "SELECT count(*) FROM pg_catalog.unnest(ARRAY[
        'public.member_schedule_card_templates',
        'public.message_strings',
        'public.message_strings_id_seq',
        'public.notification_template_revisions',
        'public.notification_template_revisions_id_seq',
        'public.notification_templates',
        'public.notification_templates_id_seq',
        'public.source_observation_consumer_offsets',
        'public.youtube_channel_profiles',
        'public.youtube_community_shorts_source_posts',
        'public.youtube_notification_delivery_telemetry',
        'public.youtube_notification_delivery_telemetry_id_seq']) AS retired(name)
     WHERE pg_catalog.to_regclass(retired.name) IS NOT NULL",
);
const RETIRED_FUNCTION: Statement = Statement::asset(
    "SELECT pg_catalog.to_regprocedure('public.notification_template_row_version()') IS NULL",
);

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn retired_tables_and_template_version_trigger_function_are_absent() {
    let database = TestDatabase::new().await;
    let lease = lease(&database).await;
    let remaining: i64 = lease
        .query_one(&RETIRED_RELATIONS, &[])
        .await
        .expect("retired relations")
        .get(0);
    assert_eq!(remaining, 0);
    let dropped: bool = lease
        .query_one(&RETIRED_FUNCTION, &[])
        .await
        .expect("retired function")
        .get(0);
    assert!(dropped);
}
