SELECT DISTINCT o.video_id
FROM youtube_schedule_items o
LEFT JOIN youtube_live_sessions s ON s.video_id = o.video_id
WHERE o.provider = 'hololive_official'
  AND cardinality(o.collabo_talent_names) > 0
  AND (o.scheduled_at > $1 AND o.scheduled_at < $2
       OR s.scheduled_start_time > $1 AND s.scheduled_start_time < $2
       OR EXISTS (
           SELECT 1 FROM youtube_schedule_items h
           WHERE h.video_id = o.video_id AND h.provider <> 'hololive_official'
             AND h.scheduled_at > $1 AND h.scheduled_at < $2))
ORDER BY o.video_id
