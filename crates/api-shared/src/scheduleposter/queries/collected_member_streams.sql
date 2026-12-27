WITH session_base AS MATERIALIZED (
    SELECT s.video_id, s.channel_id, s.status, COALESCE(s.title, '') AS title,
           COALESCE(s.started_at, s.scheduled_start_time) AS effective_start,
           s.scheduled_start_time, s.started_at, s.ended_at, s.topic_id, s.is_premiere,
           GREATEST(s.title_observed_at, s.schedule_observed_at, s.status_observed_at, s.started_at, s.ended_at) AS session_observed_at
    FROM youtube_live_sessions s
    WHERE s.channel_id = $1
      AND COALESCE(s.started_at, s.scheduled_start_time) >= $2
      AND COALESCE(s.started_at, s.scheduled_start_time) < $3
), matched_items AS MATERIALIZED (
    SELECT i.video_id, i.provider, i.title, i.updated_at, i.group_key, i.external_id
    FROM youtube_schedule_items i
    WHERE i.video_id <> ''
      AND i.video_id IN (SELECT video_id FROM session_base)
), o AS (
    SELECT DISTINCT ON (video_id) video_id, title, updated_at
    FROM matched_items
    WHERE provider = 'hololive_official'
    ORDER BY video_id, updated_at DESC, group_key, external_id
), h AS (
    SELECT DISTINCT ON (video_id) video_id, title, updated_at
    FROM matched_items
    WHERE provider = 'holodex'
    ORDER BY video_id, updated_at DESC, group_key, external_id
)
SELECT s.video_id::text,
       s.channel_id::text,
       ''::text AS provider,
       true AS from_session,
       s.status,
       COALESCE(NULLIF(s.title, ''), h.title, o.title, '') AS title,
       s.effective_start,
       s.started_at,
       s.ended_at,
       s.topic_id,
       s.is_premiere,
       a.availability,
       COALESCE(v.is_short, false) AS is_short,
       d.broadcast_type,
       COALESCE(guests.participating, '{}') AS collabo_talent_names,
       GREATEST(s.session_observed_at, o.updated_at, h.updated_at) AS observed_at,
       r.end_reason,
       s.scheduled_start_time AS scheduled_at
FROM session_base s
LEFT JOIN youtube_confirmed_collabs guests ON guests.video_id = s.video_id
LEFT JOIN o ON o.video_id = s.video_id
LEFT JOIN h ON h.video_id = s.video_id
LEFT JOIN youtube_video_availability a ON a.video_id = s.video_id
LEFT JOIN youtube_videos v ON v.video_id = s.video_id
LEFT JOIN youtube_broadcast_type_decisions d
  ON d.video_id = s.video_id
 AND d.title = s.title
 AND d.outcome = 'decided'
 AND d.confidence >= 0.3
LEFT JOIN youtube_live_reconciliation_heads r ON r.video_id = s.video_id
UNION ALL
SELECT i.video_id,
       COALESCE(NULLIF(s.channel_id::text, ''), i.channel_id) AS channel_id,
       i.provider,
       (s.video_id IS NOT NULL) AS from_session,
       COALESCE(
           s.status,
           CASE
               WHEN i.ended_at IS NOT NULL THEN 'ENDED'
               WHEN i.is_live THEN 'LIVE'
               ELSE 'UPCOMING'
           END
       ) AS status,
       COALESCE(NULLIF(s.title::text, ''), i.title) AS title,
       i.scheduled_at AS effective_start,
       s.started_at,
       CASE
           WHEN s.video_id IS NOT NULL THEN s.ended_at
           ELSE i.ended_at
       END AS ended_at,
       COALESCE(s.topic_id, '') AS topic_id,
       s.is_premiere,
       a.availability,
       COALESCE(v.is_short, false) AS is_short,
       d.broadcast_type,
       COALESCE(guests.participating, '{}'),
       GREATEST(
           s.title_observed_at,
           s.schedule_observed_at,
           s.status_observed_at,
           s.started_at,
           s.ended_at,
           i.updated_at
       ) AS observed_at,
       r.end_reason,
       i.scheduled_at
FROM youtube_schedule_items i
LEFT JOIN youtube_confirmed_collabs guests ON guests.video_id = i.video_id
LEFT JOIN youtube_live_sessions s ON i.video_id <> '' AND s.video_id = i.video_id
LEFT JOIN youtube_video_availability a ON i.video_id <> '' AND a.video_id = i.video_id
LEFT JOIN youtube_videos v ON i.video_id <> '' AND v.video_id = i.video_id
LEFT JOIN youtube_broadcast_type_decisions d
  ON i.video_id <> ''
 AND d.video_id = i.video_id
 AND d.title = COALESCE(NULLIF(s.title::text, ''), i.title)
 AND d.outcome = 'decided'
 AND d.confidence >= 0.3
LEFT JOIN youtube_live_reconciliation_heads r ON i.video_id <> '' AND r.video_id = i.video_id
WHERE COALESCE(NULLIF(s.channel_id::text, ''), i.channel_id) = $1
  AND i.scheduled_at >= $2
  AND i.scheduled_at < $3
  AND (
      i.video_id = ''
      OR NOT EXISTS (
          SELECT 1
          FROM youtube_live_sessions s2
          WHERE s2.video_id = i.video_id
            AND COALESCE(s2.started_at, s2.scheduled_start_time) IS NOT NULL
      )
  )
