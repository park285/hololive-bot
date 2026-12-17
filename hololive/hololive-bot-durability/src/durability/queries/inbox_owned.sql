SELECT EXISTS (
    SELECT 1
    FROM bot_webhook_inbox
    WHERE message_id = ?1
      AND claim_token = ?2
      AND status = 'processing'
      AND lease_until > ?3
)
