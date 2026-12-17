WITH candidate_ids AS (
    SELECT DISTINCT g.video_id
    FROM youtube_schedule_items g
    LEFT JOIN youtube_live_sessions s ON s.video_id = g.video_id
    WHERE g.video_id <> ''
      AND g.provider IN ('hololive_official', 'holodex')
      AND cardinality(g.collabo_talent_names) > 0
      AND (
          (COALESCE(s.started_at, s.scheduled_start_time) IS NOT NULL
           AND COALESCE(s.started_at, s.scheduled_start_time) >= $1
           AND COALESCE(s.started_at, s.scheduled_start_time) < $2)
          OR (COALESCE(s.started_at, s.scheduled_start_time) IS NULL
              AND g.scheduled_at >= $1
              AND g.scheduled_at < $2)
      )
), matched AS MATERIALIZED (
    SELECT i.video_id, i.provider, i.channel_id, i.title, i.scheduled_at, i.is_live, i.ended_at,
           i.collabo_talent_names, i.updated_at, i.group_key, i.external_id
    FROM youtube_schedule_items i
    WHERE i.video_id IN (SELECT video_id FROM candidate_ids)
), o AS (
    SELECT DISTINCT ON (video_id) video_id, title, scheduled_at, is_live, ended_at, collabo_talent_names, updated_at
    FROM matched
    WHERE provider = 'hololive_official'
    ORDER BY video_id, updated_at DESC, group_key, external_id
), h AS (
    SELECT DISTINCT ON (video_id) video_id, provider, channel_id, title, scheduled_at, is_live, ended_at, updated_at
    FROM matched
    WHERE provider <> 'hololive_official' AND channel_id <> ''
    ORDER BY video_id, updated_at DESC, group_key, provider, external_id
), m AS (
    SELECT DISTINCT ON (video_id) video_id, collabo_talent_names, updated_at
    FROM matched
    WHERE provider = 'holodex'
    ORDER BY video_id, updated_at DESC, group_key, external_id
)
SELECT c.video_id,
       COALESCE(NULLIF(s.channel_id::text, ''), h.channel_id, '') AS channel_id,
       COALESCE(h.provider, 'hololive_official') AS provider,
       (s.video_id IS NOT NULL) AS from_session,
       COALESCE(
           s.status,
           CASE
               WHEN COALESCE(h.ended_at, o.ended_at) IS NOT NULL THEN 'ENDED'
               WHEN COALESCE(h.is_live, o.is_live, false) THEN 'LIVE'
               ELSE 'UPCOMING'
           END
       ) AS status,
       COALESCE(NULLIF(s.title::text, ''), h.title, o.title, '') AS title,
       COALESCE(s.started_at, s.scheduled_start_time, h.scheduled_at, o.scheduled_at) AS effective_start,
       s.started_at,
       CASE
           WHEN s.video_id IS NOT NULL THEN s.ended_at
           ELSE COALESCE(h.ended_at, o.ended_at)
       END AS ended_at,
       COALESCE(s.topic_id, '') AS topic_id,
       s.is_premiere,
       a.availability,
       COALESCE(v.is_short, false) AS is_short,
       d.broadcast_type,
       COALESCE(o.collabo_talent_names, '{}') || COALESCE(m.collabo_talent_names, '{}') AS collabo_talent_names,
       GREATEST(
           s.title_observed_at,
           s.schedule_observed_at,
           s.status_observed_at,
           s.started_at,
           s.ended_at,
           o.updated_at,
           h.updated_at,
           m.updated_at
       ) AS observed_at,
       r.end_reason,
       COALESCE(s.scheduled_start_time, h.scheduled_at, o.scheduled_at) AS scheduled_at
FROM candidate_ids c
LEFT JOIN o ON o.video_id = c.video_id
LEFT JOIN h ON h.video_id = c.video_id
LEFT JOIN m ON m.video_id = c.video_id
LEFT JOIN youtube_live_sessions s ON s.video_id = c.video_id
LEFT JOIN youtube_video_availability a ON a.video_id = c.video_id
LEFT JOIN youtube_videos v ON v.video_id = c.video_id
LEFT JOIN youtube_broadcast_type_decisions d
  ON d.video_id = c.video_id
 AND d.title = COALESCE(NULLIF(s.title::text, ''), h.title, o.title, '')
 AND d.outcome = 'decided'
 AND d.confidence >= 0.3
LEFT JOIN youtube_live_reconciliation_heads r ON r.video_id = c.video_id
WHERE COALESCE(s.started_at, s.scheduled_start_time, h.scheduled_at, o.scheduled_at) >= $1
  AND COALESCE(s.started_at, s.scheduled_start_time, h.scheduled_at, o.scheduled_at) < $2
UNION ALL
SELECT i.video_id,
       i.channel_id,
       i.provider,
       false AS from_session,
       CASE
           WHEN i.ended_at IS NOT NULL THEN 'ENDED'
           WHEN i.is_live THEN 'LIVE'
           ELSE 'UPCOMING'
       END AS status,
       i.title,
       i.scheduled_at AS effective_start,
       NULL::timestamptz AS started_at,
       i.ended_at,
       ''::text AS topic_id,
       NULL::boolean AS is_premiere,
       NULL::text AS availability,
       false AS is_short,
       NULL::text AS broadcast_type,
       i.collabo_talent_names,
       i.updated_at AS observed_at,
       NULL::text AS end_reason,
       i.scheduled_at
FROM youtube_schedule_items i
WHERE i.video_id = ''
  AND i.provider IN ('hololive_official', 'holodex')
  AND cardinality(i.collabo_talent_names) > 0
  AND i.scheduled_at >= $1
  AND i.scheduled_at < $2
