SELECT v.video_id, COALESCE(o.title, h.title), COALESCE(s.scheduled_start_time, h.scheduled_at, o.scheduled_at),
    COALESCE(o.collabo_talent_names, '{}') || COALESCE(m.collabo_talent_names, '{}'), COALESCE(NULLIF(s.channel_id, ''), h.channel_id, '')
FROM unnest($1::text[]) AS v(video_id)
LEFT JOIN LATERAL (
    SELECT title, scheduled_at, is_live, ended_at, collabo_talent_names
    FROM youtube_schedule_items
    WHERE provider = 'hololive_official' AND video_id = v.video_id
    ORDER BY updated_at DESC, group_key, external_id
    LIMIT 1
) o ON true
LEFT JOIN LATERAL (
    SELECT channel_id, title, scheduled_at, is_live, ended_at
    FROM youtube_schedule_items
    WHERE video_id = v.video_id AND provider <> 'hololive_official' AND channel_id <> ''
    ORDER BY updated_at DESC, group_key, provider, external_id
    LIMIT 1
) h ON true
LEFT JOIN LATERAL (
    SELECT collabo_talent_names
    FROM youtube_schedule_items
    WHERE provider = 'holodex' AND video_id = v.video_id
    ORDER BY updated_at DESC, group_key, external_id
    LIMIT 1
) m ON true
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
