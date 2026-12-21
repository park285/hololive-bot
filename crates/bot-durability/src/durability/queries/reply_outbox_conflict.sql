SELECT coalesce(migrated_media_hash, payload_hash), client_request_id, media_count IS NULL AND payload IS NULL
FROM bot_reply_outbox
WHERE message_id = ?1
  AND phase = ?2
  AND ordinal = ?3
