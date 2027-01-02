WITH requested AS (
    SELECT video_id FROM unnest($1::text[]) AS v(video_id)
)
SELECT v.video_id, COALESCE(o.title, h.title), COALESCE(s.scheduled_start_time, h.scheduled_at, o.scheduled_at),
    guests.participating, COALESCE(NULLIF(s.channel_id, ''), h.channel_id, ''), COALESCE(s.topic_id, '')
FROM requested v
CROSS JOIN LATERAL (
    SELECT participating FROM youtube_confirmed_collabs WHERE video_id = v.video_id
    LIMIT 1
) guests
LEFT JOIN LATERAL (
    SELECT title, scheduled_at, is_live, ended_at FROM youtube_schedule_items
    WHERE video_id = v.video_id AND provider = 'hololive_official'
    ORDER BY updated_at DESC, group_key, external_id LIMIT 1
) o ON true
LEFT JOIN LATERAL (
    SELECT channel_id, title, scheduled_at, is_live, ended_at FROM youtube_schedule_items
    WHERE video_id = v.video_id AND provider <> 'hololive_official' AND channel_id <> ''
    ORDER BY updated_at DESC, group_key, provider, external_id LIMIT 1
) h ON true
LEFT JOIN youtube_live_sessions s ON s.video_id = v.video_id
LEFT JOIN youtube_videos yv ON yv.video_id = v.video_id
LEFT JOIN youtube_video_availability a ON a.video_id = v.video_id
LEFT JOIN youtube_live_reconciliation_heads r ON r.video_id = v.video_id
WHERE COALESCE(o.title, h.title) IS NOT NULL
  AND NOT COALESCE(o.is_live, false)
  AND o.ended_at IS NULL
  AND NOT COALESCE(h.is_live, false)
  AND h.ended_at IS NULL
  AND s.started_at IS NULL
  AND s.ended_at IS NULL
  AND COALESCE(s.status, 'UPCOMING') = 'UPCOMING'
  AND NOT COALESCE(s.is_premiere, false)
  AND NOT COALESCE(yv.is_short, false)
  AND lower(COALESCE(s.topic_id, '')) <> 'freechat'
  AND COALESCE(a.availability, '') <> 'PUBLIC_UNAVAILABLE'
  AND COALESCE(r.end_reason, '') <> 'CANCELLED_BEFORE_LIVE'
