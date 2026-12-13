WITH picked AS (
    SELECT id
    FROM alarm_dispatch_deliveries
    WHERE status = :'status'
      AND :"timestamp_column" < NOW() - (:'retention_days'::INT * INTERVAL '1 day')
    ORDER BY :"timestamp_column" ASC, id ASC
    LIMIT :'limit'::INT
)
DELETE FROM alarm_dispatch_deliveries d
USING picked
WHERE d.id = picked.id
  AND d.status = :'status'
  AND d.:"timestamp_column" < NOW() - (:'retention_days'::INT * INTERVAL '1 day')
RETURNING d.id;

WITH picked AS (
    SELECT e.id
    FROM alarm_dispatch_events e
    WHERE e.created_at < NOW() - (:'retention_days'::INT * INTERVAL '1 day')
      AND NOT EXISTS (
          SELECT 1
          FROM alarm_dispatch_deliveries d
          WHERE d.event_id = e.id
      )
    ORDER BY e.created_at ASC, e.id ASC
    LIMIT :'limit'::INT
)
DELETE FROM alarm_dispatch_events e
USING picked
WHERE e.id = picked.id
RETURNING e.id;
