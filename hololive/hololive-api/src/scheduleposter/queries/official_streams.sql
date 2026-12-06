SELECT o.video_id, o.title, COALESCE(s.scheduled_start_time, h.scheduled_at, o.scheduled_at), o.collabo_talent_names, COALESCE(NULLIF(s.channel_id, ''), h.channel_id, '')
FROM (
    SELECT DISTINCT ON (video_id) video_id, title, scheduled_at, is_live, ended_at, collabo_talent_names
    FROM youtube_schedule_items
    WHERE provider = 'hololive_official' AND video_id = ANY($1)
    ORDER BY video_id, updated_at DESC, group_key, external_id
) o
LEFT JOIN LATERAL (
    SELECT channel_id, scheduled_at, is_live, ended_at
    FROM youtube_schedule_items
    WHERE video_id = o.video_id AND provider <> 'hololive_official' AND channel_id <> ''
    ORDER BY updated_at DESC, group_key, provider, external_id
    LIMIT 1
) h ON true
LEFT JOIN youtube_live_sessions s ON s.video_id = o.video_id
WHERE cardinality(o.collabo_talent_names) > 0
  AND NOT o.is_live
  AND o.ended_at IS NULL
  AND NOT COALESCE(h.is_live, false)
  AND h.ended_at IS NULL
  AND s.started_at IS NULL
  AND s.ended_at IS NULL
  AND COALESCE(s.status, 'UPCOMING') = 'UPCOMING'
