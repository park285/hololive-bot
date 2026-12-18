SELECT DISTINCT g.video_id
FROM youtube_schedule_items g
LEFT JOIN youtube_live_sessions s ON s.video_id = g.video_id
LEFT JOIN (
    SELECT DISTINCT video_id, provider
    FROM youtube_schedule_items
    WHERE scheduled_at > $1 AND scheduled_at < $2
) h ON h.video_id = g.video_id AND h.provider <> g.provider
WHERE g.provider IN ('hololive_official', 'holodex')
  AND cardinality(g.collabo_talent_names) > 0
  AND (g.scheduled_at > $1 AND g.scheduled_at < $2
       OR s.scheduled_start_time > $1 AND s.scheduled_start_time < $2
       OR h.video_id IS NOT NULL)
ORDER BY g.video_id
