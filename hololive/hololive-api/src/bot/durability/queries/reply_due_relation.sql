FROM bot_reply_outbox AS candidate
WHERE candidate.status IN ({{reply_due_statuses}})
  AND candidate.available_at <= ?1
