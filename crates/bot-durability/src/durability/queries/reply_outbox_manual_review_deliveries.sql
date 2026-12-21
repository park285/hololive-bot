SELECT id,
       CASE WHEN instr(room_id, ?2) = 1 THEN 'kakao' ELSE 'iris' END,
       CASE
           WHEN instr(room_id, ?2) <> 1 THEN 'reply'
           WHEN json_type(payload, '$.response') IS NOT 'object' THEN 'unknown'
           WHEN json_type(payload, '$.callback') = 'object' THEN 'callback'
           WHEN json_type(payload, '$.callback') IS NULL THEN 'push'
           ELSE 'unknown'
       END,
       attempts, operator_replay_grants, created_at, updated_at,
       CASE
           WHEN last_error = 'invalid_reply_media' THEN 'invalid_reply_media'
           WHEN last_error = ?3 THEN 'submit_unconfirmed'
           WHEN last_error = 'kakao_dispatch_deadline_exceeded' THEN 'dispatch_timeout'
           WHEN last_error = 'kakao_dispatch_canceled' THEN 'dispatch_canceled'
           WHEN instr(room_id, ?2) = 1 THEN 'official_review'
           WHEN iris_request_id <> '' THEN 'handoff_review'
           ELSE 'submit_review'
       END
FROM bot_reply_outbox
WHERE status = 'manual_review'
ORDER BY updated_at, id
LIMIT ?1
