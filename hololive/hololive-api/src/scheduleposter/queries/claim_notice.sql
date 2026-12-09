UPDATE schedule_poster_notices n
SET lease_until = GREATEST(
    now() + make_interval(secs => $1),
    COALESCE(n.lease_until + interval '1 microsecond', '-infinity'::timestamptz)
)
WHERE n.id = (
    SELECT id
    FROM schedule_poster_notices
    WHERE status = 'pending' AND (lease_until IS NULL OR lease_until < now())
    ORDER BY id
    LIMIT 1
    FOR UPDATE SKIP LOCKED
)
RETURNING n.id, n.kind, n.poster_id, n.channel_id, COALESCE(n.post_id, 0), n.created_at, now(), n.lease_until,
    COALESCE((SELECT split_part(d.body, E'\n', 1) FROM schedule_poster_posts d WHERE d.post_id = n.post_id AND d.channel_id = n.channel_id), '')
