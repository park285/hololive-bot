INSERT INTO alarm_upcoming_candidates
    (dedupe_key, event_key, payload_hash, channel_id, stream_id, room_id,
     scheduled_at, notification, selected_at, checked_at)
SELECT dedupe_key, event_key, payload_hash, $2, stream_id, room_id,
       scheduled_at, notification, $3, $3
FROM jsonb_to_recordset($1::jsonb) AS x(
    dedupe_key TEXT, event_key TEXT, payload_hash TEXT, stream_id TEXT,
    room_id TEXT, scheduled_at TIMESTAMPTZ, notification JSONB)
ON CONFLICT (dedupe_key) DO UPDATE
SET notification = EXCLUDED.notification,
    payload_hash = EXCLUDED.payload_hash,
    selected_at = EXCLUDED.selected_at,
    checked_at = EXCLUDED.checked_at,
    outcome = 'pending',
    terminal_at = NULL
WHERE alarm_upcoming_candidates.outcome IN ('schedule_changed', 'subscription_removed')
  AND alarm_upcoming_candidates.selected_at < EXCLUDED.selected_at
  AND alarm_upcoming_candidates.checked_at < EXCLUDED.selected_at
  AND alarm_upcoming_candidates.channel_id = EXCLUDED.channel_id
  AND alarm_upcoming_candidates.event_key = EXCLUDED.event_key
  AND alarm_upcoming_candidates.stream_id = EXCLUDED.stream_id
  AND alarm_upcoming_candidates.room_id = EXCLUDED.room_id
  AND alarm_upcoming_candidates.scheduled_at = EXCLUDED.scheduled_at
  AND EXCLUDED.scheduled_at > EXCLUDED.selected_at
  AND NOT EXISTS (
      SELECT FROM youtube_live_sessions live
      WHERE live.video_id = EXCLUDED.stream_id AND live.channel_id = EXCLUDED.channel_id
        AND (
            (live.status IN ('LIVE', 'ENDED')
             AND live.status_observed_at > alarm_upcoming_candidates.selected_at)
            OR (live.scheduled_start_time <> EXCLUDED.scheduled_at
                AND live.schedule_observed_at > alarm_upcoming_candidates.selected_at)
        )
  )
  AND NOT EXISTS (
      SELECT FROM alarm_dispatch_deliveries d
      WHERE d.dedupe_key = alarm_upcoming_candidates.dedupe_key
  )
  AND NOT EXISTS (
      SELECT FROM alarm_dispatch_events e
      WHERE e.event_key = alarm_upcoming_candidates.event_key
        AND e.payload_hash <> EXCLUDED.payload_hash
  )
