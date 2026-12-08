UPDATE bot_reply_outbox
SET status = 'pending',
    claim_token = NULL,
    lease_until = NULL,
    last_error = 'submit lease expired',
    updated_at = ?1,
    row_version = row_version + 1
WHERE id = ?2
  AND status = 'submitting'
  AND NOT {{replay_window_closed}}
