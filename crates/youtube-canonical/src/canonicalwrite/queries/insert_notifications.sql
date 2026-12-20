INSERT INTO youtube_notification_outbox
	(kind, channel_id, content_id, payload, status, attempt_count, next_attempt_at, created_at)
VALUES
/* fragment:rows */
ON CONFLICT (kind, content_id) DO NOTHING
