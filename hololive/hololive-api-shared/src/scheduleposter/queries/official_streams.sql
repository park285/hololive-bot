WITH requested AS (
    SELECT video_id FROM unnest($1::text[]) AS v(video_id)
), matched AS MATERIALIZED (
    SELECT video_id, provider, title, scheduled_at, is_live, ended_at, collabo_talent_names, channel_id, updated_at, group_key, external_id
    FROM youtube_schedule_items
    WHERE video_id IN (SELECT video_id FROM requested)
), o AS (
    SELECT DISTINCT ON (video_id) video_id, title, scheduled_at, is_live, ended_at, collabo_talent_names
    FROM matched
    WHERE provider = 'hololive_official'
    ORDER BY video_id, updated_at DESC, group_key, external_id
), h AS (
    SELECT DISTINCT ON (video_id) video_id, channel_id, title, scheduled_at, is_live, ended_at
    FROM matched
    WHERE provider <> 'hololive_official' AND channel_id <> ''
    ORDER BY video_id, updated_at DESC, group_key, provider, external_id
), m AS (
    SELECT DISTINCT ON (video_id) video_id, collabo_talent_names
    FROM matched
    WHERE provider = 'holodex'
    ORDER BY video_id, updated_at DESC, group_key, external_id
)
SELECT v.video_id, COALESCE(o.title, h.title), COALESCE(s.scheduled_start_time, h.scheduled_at, o.scheduled_at),
    COALESCE(o.collabo_talent_names, '{}') || COALESCE(m.collabo_talent_names, '{}'), COALESCE(NULLIF(s.channel_id, ''), h.channel_id, '')
FROM requested v
LEFT JOIN o ON o.video_id = v.video_id
LEFT JOIN h ON h.video_id = v.video_id
LEFT JOIN m ON m.video_id = v.video_id
LEFT JOIN youtube_live_sessions s ON s.video_id = v.video_id
WHERE cardinality(COALESCE(o.collabo_talent_names, '{}') || COALESCE(m.collabo_talent_names, '{}')) > 0
  AND COALESCE(o.title, h.title) IS NOT NULL
  AND NOT COALESCE(o.is_live, false)
  AND o.ended_at IS NULL
  AND NOT COALESCE(h.is_live, false)
  AND h.ended_at IS NULL
  AND s.started_at IS NULL
  AND s.ended_at IS NULL
  AND COALESCE(s.status, 'UPCOMING') = 'UPCOMING'
