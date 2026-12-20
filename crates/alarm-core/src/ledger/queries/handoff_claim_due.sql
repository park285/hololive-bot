WITH clock AS MATERIALIZED (
    SELECT clock_timestamp() AS now
), due AS MATERIALIZED (
    SELECT u.id
    FROM alarm_dispatch_send_units u
    WHERE u.handoff_request_id IS NOT NULL
      AND u.handoff_next_check_at <= (SELECT clock.now FROM clock)
    ORDER BY u.handoff_next_check_at ASC, u.id ASC
    LIMIT $1
    FOR UPDATE OF u SKIP LOCKED
), unit_stats AS MATERIALIZED (
    SELECT due.id,
           count(d.id) AS sent_count,
           floor(EXTRACT(EPOCH FROM (clock.now - min(d.sent_at))) * 1000)::BIGINT AS elapsed_ms,
           COALESCE(max(d.attempt_count), 0) AS attempt_count,
           COALESCE(array_agg(claim_key.value ORDER BY d.id, claim_key.ordinality)
               FILTER (WHERE claim_key.value IS NOT NULL), '{}') AS claim_keys
    FROM due
    CROSS JOIN clock
    LEFT JOIN alarm_dispatch_deliveries d
        ON d.send_unit_id = due.id AND d.status = 'sent'
    LEFT JOIN LATERAL unnest(d.claim_keys) WITH ORDINALITY AS claim_key(value, ordinality) ON TRUE
    GROUP BY due.id, clock.now
), closed_empty AS (
    UPDATE alarm_dispatch_send_units u
    SET handoff_next_check_at = NULL,
        handoff_checked_at = clock.now
    FROM unit_stats s
    CROSS JOIN clock
    WHERE u.id = s.id
      AND s.sent_count = 0
), claimed AS (
    UPDATE alarm_dispatch_send_units u
    SET handoff_next_check_at = clock.now + ($2::BIGINT * INTERVAL '1 millisecond')
    FROM unit_stats s
    CROSS JOIN clock
    WHERE u.id = s.id
      AND s.sent_count > 0
    RETURNING u.id, u.handoff_request_id, u.client_request_id, u.base_client_request_id, u.request_generation,
              u.request_delivery_ids, u.handoff_next_check_at, u.xmin::text AS claim_xid,
              s.elapsed_ms, s.attempt_count, s.claim_keys
)
SELECT id, handoff_request_id, client_request_id, base_client_request_id, request_generation,
       request_delivery_ids, handoff_next_check_at, claim_xid, elapsed_ms, attempt_count, claim_keys
FROM claimed
