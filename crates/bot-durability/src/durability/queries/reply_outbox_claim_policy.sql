SELECT {{safety_expired}}, {{official_unconfirmed}},
       CASE payload ->> 'kind'
           WHEN 'image' THEN iif(media_count = 1, media_count, NULL)
           WHEN 'images' THEN iif(media_count > 0, media_count, NULL)
           ELSE iif(
               media_count = 0
               AND NOT EXISTS (SELECT 1 FROM bot_reply_outbox_media WHERE outbox_id = candidate.id),
               media_count, NULL
           )
       END,
       payload, payload_hash,
       instr(candidate.room_id, ?5) = 1
FROM bot_reply_outbox AS candidate
WHERE candidate.id = ?6
