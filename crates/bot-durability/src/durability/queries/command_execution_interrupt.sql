UPDATE bot_command_executions
SET status = 'outcome_unknown',
    completed_at = ?2,
    updated_at = ?2
WHERE message_id = ?1
  AND status = 'claimed'
