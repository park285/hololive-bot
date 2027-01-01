use hololive_db::postgres::{Json, Pool, Querier, Statement};
use hololive_model::contracts::xtimeline::Post;
use time::OffsetDateTime;

const TARGET: Statement = Statement::asset(
    "INSERT INTO public.x_timeline_targets (x_user_id, wanted_from, wanted_until, collected_at, covered_from)
    VALUES ($1, $3, $2::timestamptz + interval '1 day', $2, $3)
    ON CONFLICT (x_user_id) DO UPDATE
    SET collected_at = EXCLUDED.collected_at, covered_from = EXCLUDED.covered_from",
);
const FORGET: Statement =
    Statement::asset("DELETE FROM public.x_timeline_posts WHERE x_user_id = $1");
const POSTS: Statement = Statement::asset(
    "INSERT INTO public.x_timeline_posts (post_id, x_user_id, posted_at, schema_version, payload, collected_at)
    SELECT post->>'id', $1, (post->>'posted_at')::timestamptz, 1, post, $2
    FROM jsonb_array_elements($3::jsonb) AS post",
);

pub async fn collect(
    admin: &Pool,
    x_user_id: &str,
    collected_at: OffsetDateTime,
    covered_from: OffsetDateTime,
    posts: &[Post],
) {
    let lease = admin.acquire().await.expect("lease");
    lease
        .execute(&TARGET, &[&x_user_id, &collected_at, &covered_from])
        .await
        .expect("collected X timeline target");
    lease
        .execute(&FORGET, &[&x_user_id])
        .await
        .expect("forget X timeline posts");
    lease
        .execute(&POSTS, &[&x_user_id, &collected_at, &Json(posts)])
        .await
        .expect("collected X timeline posts");
}
