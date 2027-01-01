DELETE FROM bot_command_executions
WHERE id IN (
    SELECT id
    FROM bot_command_executions
    WHERE status IN ('succeeded', 'failed', 'outcome_unknown')
      AND updated_at < ?1
      AND NOT EXISTS (
          SELECT 1 FROM bot_webhook_inbox
          WHERE bot_webhook_inbox.message_id = bot_command_executions.message_id
            AND bot_webhook_inbox.status IN ('pending', 'processing', 'retry')
      )
    ORDER BY updated_at ASC, id ASC
    LIMIT ?2
)
