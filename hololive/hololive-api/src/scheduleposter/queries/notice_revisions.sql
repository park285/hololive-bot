SELECT COALESCE(jsonb_object_agg(d.post_id::text, /* fragment:notice_revision */), '{}'::jsonb)
FROM schedule_poster_posts d
WHERE d.matched_poster_id = $1 AND d.matched_rows_at = $2 AND d.status = 'matched'
