SELECT position, data
FROM bot_reply_outbox_media
WHERE outbox_id = ?1
ORDER BY position
