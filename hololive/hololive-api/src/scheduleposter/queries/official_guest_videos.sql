SELECT DISTINCT g.video_id
FROM youtube_schedule_items g
LEFT JOIN youtube_live_sessions s ON s.video_id = g.video_id
WHERE g.provider IN ('hololive_official', 'holodex')
  AND cardinality(g.collabo_talent_names) > 0
  AND (g.scheduled_at > $1 AND g.scheduled_at < $2
       OR s.scheduled_start_time > $1 AND s.scheduled_start_time < $2
       OR EXISTS (
           SELECT 1 FROM youtube_schedule_items h
           WHERE h.video_id = g.video_id AND h.provider <> g.provider
             AND h.scheduled_at > $1 AND h.scheduled_at < $2))
ORDER BY g.video_id
