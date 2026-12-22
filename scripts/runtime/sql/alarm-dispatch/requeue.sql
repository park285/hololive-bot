WITH members AS MATERIALIZED (
    SELECT id, status, sent_at, cancelled_at
    FROM alarm_dispatch_deliveries
    WHERE send_unit_id = (SELECT send_unit_id FROM alarm_dispatch_deliveries WHERE id = :'id')
    ORDER BY id
    FOR UPDATE
), target AS (
    SELECT id, status
    FROM members
    WHERE (
        SELECT bool_and(status IN ('dlq', 'quarantined') AND sent_at IS NULL AND cancelled_at IS NULL)
        FROM members
    )
), updated AS (
    UPDATE alarm_dispatch_deliveries d
    SET status = 'retry',
        next_attempt_at = clock_timestamp(),
        locked_by = NULL,
        locked_at = NULL,
        lock_expires_at = NULL,
        updated_at = GREATEST(clock_timestamp(), d.updated_at + interval '1 microsecond')
    FROM target
    WHERE d.id = target.id
    RETURNING d.id, target.status AS from_status, d.status AS to_status
), audit AS (
    INSERT INTO alarm_dispatch_admin_actions (
        delivery_id, action, operator_id, reason, from_status, to_status, duplicate_risk_ack
    )
    SELECT id, 'manual_requeue', :'operator_id', :'reason', from_status, to_status, TRUE
    FROM updated
    RETURNING id
)
SELECT count(id) AS requeued_rows
FROM audit;
