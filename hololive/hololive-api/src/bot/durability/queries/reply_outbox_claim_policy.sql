SELECT {{safety_expired}}, {{official_unconfirmed}}
FROM bot_reply_outbox AS candidate
WHERE candidate.id = ?6
