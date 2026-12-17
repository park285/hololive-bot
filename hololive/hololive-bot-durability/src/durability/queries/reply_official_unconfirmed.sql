(
    instr(candidate.room_id, ?5) = 1
    AND (
        candidate.status = 'outcome_unknown'
        OR (
            candidate.status = 'pending'
            AND candidate.attempts > 0
            AND (
                candidate.operator_replay_grants = 0
                OR EXISTS (
                    SELECT 1 FROM bot_reply_outbox_replay_audit AS audit
                    WHERE audit.outbox_id = candidate.id
                      AND audit.grant_number = candidate.operator_replay_grants
                      AND audit.event_type = 'replayed'
                )
            )
        )
    )
)
