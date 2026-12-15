SELECT status, created_at, operator_replay_grants, instr(room_id, ?2) = 1
FROM bot_reply_outbox
WHERE id = ?1
