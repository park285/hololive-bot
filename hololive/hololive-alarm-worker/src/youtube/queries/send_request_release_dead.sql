WITH clock AS MATERIALIZED (
    SELECT sampled.at - $1::bigint * INTERVAL '1 millisecond' AS fresh_cutoff,
           sampled.at - $2::bigint * INTERVAL '1 millisecond' AS lock_cutoff
    FROM (SELECT clock_timestamp() AS at) AS sampled
), dead AS MATERIALIZED (
    SELECT request.base_id
    FROM youtube_notification_send_request request
    WHERE request.base_id IN (
          SELECT member.send_request_id FROM youtube_notification_delivery member
          JOIN youtube_notification_outbox parent ON parent.id = member.outbox_id
          WHERE member.send_request_id IS NOT NULL
            AND member.status = 'PENDING'
            AND parent.created_at >= (SELECT fresh_cutoff FROM clock)
      )
      AND cardinality(request.member_ids) > 1
      AND EXISTS (
          SELECT 1 FROM unnest(request.member_ids) AS ids(id)
          LEFT JOIN youtube_notification_delivery member ON member.id = ids.id
          LEFT JOIN youtube_notification_outbox parent ON parent.id = member.outbox_id
          WHERE member.id IS NULL
             OR member.status NOT IN ('PENDING', 'SENDING')
             OR parent.created_at < (SELECT fresh_cutoff FROM clock)
      )
      AND NOT EXISTS (
          SELECT 1 FROM youtube_notification_delivery member
          WHERE member.id = ANY(request.member_ids) AND member.status = 'SENDING'
      )
    ORDER BY request.base_id
    LIMIT $3
    FOR UPDATE OF request SKIP LOCKED
)
UPDATE youtube_notification_delivery AS delivery
SET send_request_id = NULL,
    row_version = delivery.row_version + 1
FROM dead
WHERE delivery.send_request_id = dead.base_id
  AND delivery.status = 'PENDING'
  AND (delivery.locked_at IS NULL OR delivery.locked_at < (SELECT lock_cutoff FROM clock))
  AND EXISTS (
      SELECT 1 FROM youtube_notification_outbox parent
      WHERE parent.id = delivery.outbox_id AND parent.created_at >= (SELECT fresh_cutoff FROM clock)
  )
RETURNING delivery.id;
