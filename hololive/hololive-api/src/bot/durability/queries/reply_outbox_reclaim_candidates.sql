SELECT id, attempts, operator_replay_grants, {{replay_window_closed}}
FROM bot_reply_outbox
WHERE status = 'submitting'
  AND lease_until <= ?1
ORDER BY lease_until ASC, id ASC
LIMIT ?2
