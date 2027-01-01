SELECT target.collected_at,
       target.covered_from,
       (
           SELECT max(post.schema_version)
           FROM public.x_timeline_posts AS post
           WHERE post.x_user_id = target.x_user_id AND post.posted_at >= $2
       ),
       (
           SELECT coalesce(
               jsonb_agg(post.payload ORDER BY post.posted_at DESC, length(post.post_id) DESC, post.post_id DESC),
               '[]'::jsonb
           )
           FROM public.x_timeline_posts AS post
           WHERE post.x_user_id = target.x_user_id AND post.posted_at >= $2
       )
FROM public.x_timeline_targets AS target
WHERE target.x_user_id = $1 AND target.collected_at IS NOT NULL
