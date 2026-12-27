SELECT COALESCE(r.handoff_next_check_at = $2::TIMESTAMPTZ
                AND r.handoff_checked_at IS NULL AND r.xmin = $7::text::xid, FALSE) AS token_matches,
       COALESCE(r.handoff_request_id = $3::TEXT
                AND r.generation = $4::INT
                AND r.message_hash = $5::TEXT
                AND r.member_ids = $6::BIGINT[], FALSE) AS request_matches
FROM youtube_notification_send_request r
WHERE r.base_id = $1
FOR UPDATE OF r
