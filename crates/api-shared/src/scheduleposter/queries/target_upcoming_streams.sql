SELECT s.video_id::text, COALESCE(s.title, ''), s.scheduled_start_time, COALESCE(s.topic_id, '')
FROM youtube_live_sessions s
LEFT JOIN youtube_videos yv ON yv.video_id = s.video_id
LEFT JOIN youtube_video_availability a ON a.video_id = s.video_id
LEFT JOIN youtube_live_reconciliation_heads r ON r.video_id = s.video_id
WHERE s.channel_id = $1
  AND s.status = 'UPCOMING'
  AND s.started_at IS NULL
  AND s.ended_at IS NULL
  AND s.scheduled_start_time > $2
  AND s.scheduled_start_time < $3
  AND NOT COALESCE(s.is_premiere, false)
  AND NOT COALESCE(yv.is_short, false)
  AND lower(COALESCE(s.topic_id, '')) <> 'freechat'
  AND COALESCE(a.availability, '') <> 'PUBLIC_UNAVAILABLE'
  AND COALESCE(r.end_reason, '') <> 'CANCELLED_BEFORE_LIVE'
ORDER BY s.scheduled_start_time, s.video_id
