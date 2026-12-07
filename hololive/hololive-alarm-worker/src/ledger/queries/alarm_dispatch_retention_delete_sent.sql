WITH picked AS (
    SELECT d.id
    FROM alarm_dispatch_deliveries d
    WHERE d.status = 'sent'
      AND d.sent_at < NOW() - ($1::int * INTERVAL '1 day')
      AND NOT EXISTS (
          SELECT 1
          FROM alarm_dispatch_send_units u
          WHERE u.id = d.send_unit_id
            AND u.handoff_next_check_at IS NOT NULL
      )
    ORDER BY d.sent_at ASC, d.id ASC
    LIMIT $2
)
DELETE FROM alarm_dispatch_deliveries d
WHERE d.id = ANY(ARRAY(SELECT id FROM picked))
  AND d.status = 'sent'
  AND d.sent_at < NOW() - ($1::int * INTERVAL '1 day')
  AND NOT EXISTS (
      SELECT 1
      FROM alarm_dispatch_send_units u
      WHERE u.id = d.send_unit_id
        AND u.handoff_next_check_at IS NOT NULL
  )
