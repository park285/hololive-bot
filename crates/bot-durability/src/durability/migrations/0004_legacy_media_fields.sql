DROP INDEX idx_bot_reply_outbox_media_upgrade;
CREATE INDEX idx_bot_reply_outbox_media_upgrade ON bot_reply_outbox(id)
WHERE media_count IS NULL AND payload IS NOT NULL
  AND (json_type(payload, '$.image') IS NOT NULL OR json_type(payload, '$.images') IS NOT NULL);
