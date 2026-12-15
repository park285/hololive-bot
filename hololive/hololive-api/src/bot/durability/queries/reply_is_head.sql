candidate.id = (
    SELECT active.id FROM bot_reply_outbox AS active
    WHERE active.room_id = candidate.room_id
      AND active.status IN ({{reply_active_statuses}})
    ORDER BY active.id
    LIMIT 1
)
