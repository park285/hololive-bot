SELECT id, payload, payload_hash, json_remove(payload, '$.image', '$.images')
FROM bot_reply_outbox
WHERE media_count IS NULL AND payload IS NOT NULL
  AND (json_type(payload, '$.image') IS NOT NULL OR json_type(payload, '$.images') IS NOT NULL)
ORDER BY id
LIMIT 1
