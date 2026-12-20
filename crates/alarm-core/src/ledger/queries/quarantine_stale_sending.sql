WITH clock AS MATERIALIZED (
    SELECT clock_timestamp() AS now
), stale_units AS MATERIALIZED (
    SELECT DISTINCT d.send_unit_id AS id
    FROM alarm_dispatch_deliveries d
    WHERE d.status = 'sending'
      AND d.sending_started_at < (SELECT clock.now FROM clock) - ($2::BIGINT * INTERVAL '1 millisecond')
      AND d.send_unit_id IS NOT NULL
    ORDER BY d.send_unit_id
    LIMIT $1
), locked_units AS MATERIALIZED (
    SELECT u.id
    FROM alarm_dispatch_send_units u
    JOIN stale_units s ON s.id = u.id
    ORDER BY u.id
    FOR UPDATE OF u SKIP LOCKED
), unit_members AS MATERIALIZED (
    SELECT d.id, d.send_unit_id, d.status, d.sending_started_at
    FROM alarm_dispatch_deliveries d
    WHERE d.send_unit_id IN (SELECT id FROM locked_units)
    ORDER BY d.id
    FOR UPDATE OF d
), eligible_units AS MATERIALIZED (
    SELECT um.send_unit_id AS id
    FROM unit_members um
    CROSS JOIN clock
    GROUP BY um.send_unit_id
    HAVING bool_or(
        um.status = 'sending'
        AND um.sending_started_at < clock.now - ($2::BIGINT * INTERVAL '1 millisecond')
    )
), picked_unit_members AS MATERIALIZED (
    SELECT um.id
    FROM unit_members um
    WHERE um.send_unit_id IN (SELECT id FROM eligible_units)
      AND um.status = 'sending'
), picked_unassigned AS MATERIALIZED (
    SELECT d.id
    FROM alarm_dispatch_deliveries d
    WHERE d.send_unit_id IS NULL
      AND d.status = 'sending'
      AND d.sending_started_at < (SELECT clock.now FROM clock) - ($2::BIGINT * INTERVAL '1 millisecond')
    ORDER BY d.id
    LIMIT $1
    FOR UPDATE OF d SKIP LOCKED
)
UPDATE alarm_dispatch_deliveries d
SET status = 'quarantined',
    quarantined_at = clock.now,
    locked_by = NULL,
    locked_at = NULL,
    lock_expires_at = NULL,
    last_error = 'stale sending; external send outcome unknown',
    last_error_code = 'stale_sending',
    updated_at = clock.now
FROM (
    SELECT id FROM picked_unit_members
    UNION ALL
    SELECT id FROM picked_unassigned
) AS picked
CROSS JOIN clock
WHERE d.id = picked.id
