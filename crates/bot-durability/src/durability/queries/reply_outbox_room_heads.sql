WITH RECURSIVE room_heads(id) AS (
    SELECT (
        SELECT id FROM bot_reply_outbox
        WHERE status IN ({{reply_active_statuses}})
        ORDER BY room_id, id
        LIMIT 1
    )
    UNION ALL
    SELECT (
        SELECT next.id FROM bot_reply_outbox AS next
        WHERE next.room_id > previous.room_id
          AND next.status IN ({{reply_active_statuses}})
        ORDER BY next.room_id, next.id
        LIMIT 1
    )
    FROM room_heads CROSS JOIN bot_reply_outbox AS previous
    WHERE previous.id = room_heads.id
)
SELECT CASE WHEN head.status IN ({{reply_due_statuses}}) AND head.available_at <= ?1
                 AND (?2 IS NULL OR instr(head.room_id, ?2) = 1)
            THEN head.available_at END, head.id
FROM room_heads CROSS JOIN bot_reply_outbox AS head
WHERE head.id = room_heads.id
