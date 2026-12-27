UPDATE youtube_notification_send_request
SET handoff_next_check_at = LEAST(
        clock_timestamp() + ($2::BIGINT * INTERVAL '1 millisecond'),
        $3::TIMESTAMPTZ + ($4::BIGINT * INTERVAL '1 millisecond')),
    handoff_checked_at = NULL,
    handoff_settled_action = NULL,
    handoff_settled_claim_xid = NULL
WHERE base_id = $1
