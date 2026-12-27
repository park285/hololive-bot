SELECT {{safety_expired}}, {{official_unconfirmed}},
       CASE
           WHEN json_type(payload, '$.image') IS NOT NULL OR json_type(payload, '$.images') IS NOT NULL THEN NULL
           WHEN payload ->> 'kind' = 'image' THEN iif(media_count = 1, media_count, NULL)
           WHEN payload ->> 'kind' = 'images' THEN iif(media_count > 0, media_count, NULL)
           WHEN coalesce(media_count, 0) = 0 AND migrated_media_hash IS NULL
                AND NOT EXISTS (SELECT 1 FROM bot_reply_outbox_media WHERE outbox_id = candidate.id)
           THEN 0
       END,
       payload, coalesce(migrated_media_hash, payload_hash),
       instr(candidate.room_id, ?5) = 1
FROM bot_reply_outbox AS candidate
WHERE candidate.id = ?6
