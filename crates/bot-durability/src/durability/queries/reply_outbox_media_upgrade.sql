UPDATE bot_reply_outbox
SET payload = ?2, media_count = ?3, migrated_media_hash = ?4, row_version = row_version + 1
WHERE id = ?1 AND media_count IS NULL AND payload IS NOT NULL
