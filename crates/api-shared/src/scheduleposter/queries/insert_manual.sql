WITH candidate AS (
    SELECT ('x' || left(encode(sha256(convert_to('manual:' || m.channel_id || ':' || h.image_sha256, 'UTF8')), 'hex'), 15))::bit(60)::bigint + 1 AS id,
           m.channel_id, h.image_sha256
    FROM (SELECT channel_id FROM members WHERE channel_id = $1 LIMIT 1) AS m
    CROSS JOIN LATERAL (SELECT encode(sha256($3::bytea), 'hex') AS image_sha256) AS h
), inserted AS (
    INSERT INTO schedule_posters (
        id, source, channel_id, x_user_id, post_url, image_url, image_sha256, image_data, image_mime, posted_at, text_excerpt, review_requested_at
    )
    SELECT c.id, 'manual', c.channel_id, '', $2, '', c.image_sha256, $3, $4, now(), '', now()
    FROM candidate AS c
    ON CONFLICT (id) DO NOTHING
    RETURNING id
)
SELECT (SELECT id FROM candidate), EXISTS (SELECT 1 FROM inserted)
