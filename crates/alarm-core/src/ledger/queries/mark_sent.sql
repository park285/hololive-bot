WITH unit AS MATERIALIZED (
    SELECT u.id, u.request_delivery_ids, u.room_id
    FROM alarm_dispatch_send_units u
    WHERE u.id = $3
    FOR UPDATE
), input AS MATERIALIZED (
    SELECT input.id, input.attempt_count
    FROM jsonb_to_recordset($1::jsonb) AS input(id BIGINT, attempt_count INT)
), locked AS MATERIALIZED (
    SELECT d.id, d.status, d.locked_by, d.attempt_count, d.send_unit_id,
           COALESCE(d.send_unit_id = (SELECT unit.id FROM unit), FALSE) AS unit_matches
    FROM alarm_dispatch_deliveries d
    WHERE d.send_unit_id = (SELECT unit.id FROM unit)
       OR d.id IN (SELECT input.id FROM input)
    ORDER BY d.id
    FOR UPDATE OF d
), clock AS MATERIALIZED (
    SELECT clock_timestamp() AS now
    FROM (SELECT count(locked.id) AS locked_count FROM locked) AS acquired
), unit_members AS MATERIALIZED (
    SELECT COALESCE(array_agg(locked.id ORDER BY locked.id), '{}') AS ids
    FROM locked
    WHERE locked.unit_matches
), claimed AS MATERIALIZED (
    SELECT COALESCE(array_agg(input.id ORDER BY input.id), '{}') AS ids
    FROM input
), unit_checked AS MATERIALIZED (
    SELECT unit_members.ids = claimed.ids
               AND (unit.request_delivery_ids IS NULL
                    OR (unit.request_delivery_ids @> claimed.ids AND unit.request_delivery_ids <@ claimed.ids))
               AS membership_matches
    FROM unit
    CROSS JOIN unit_members
    CROSS JOIN claimed
), checked AS MATERIALIZED (
    SELECT locked.id, locked.status,
           locked.status = 'sending' AS status_matches,
           COALESCE(locked.locked_by = $2, FALSE) AS owner_matches,
           locked.attempt_count = input.attempt_count AS version_matches,
           locked.unit_matches AND COALESCE(unit_checked.membership_matches, FALSE) AS membership_matches
    FROM locked
    JOIN input ON input.id = locked.id
    LEFT JOIN unit_checked ON TRUE
), all_valid AS MATERIALIZED (
    SELECT count(checked.id) = (SELECT count(input.id) FROM input)
           AND EXISTS (SELECT 1 FROM claimed WHERE cardinality(claimed.ids) > 0)
           AND COALESCE(bool_and(
               checked.status_matches
               AND checked.owner_matches
               AND checked.version_matches
               AND checked.membership_matches
           ), FALSE) AS ok
    FROM checked
), updated AS (
    UPDATE alarm_dispatch_deliveries d
    SET status = CASE WHEN $5::BIGINT IS NULL THEN 'cancelled' ELSE 'sent' END,
        sent_at = CASE WHEN $5::BIGINT IS NOT NULL THEN clock.now END,
        cancelled_at = CASE WHEN $5::BIGINT IS NULL THEN clock.now END,
        attempt_count = d.attempt_count + CASE WHEN $5::BIGINT IS NULL THEN 1 ELSE 0 END,
        last_error = CASE WHEN $5::BIGINT IS NULL THEN 'iris reply failed: bot account is not in the room' ELSE d.last_error END,
        last_error_code = CASE WHEN $5::BIGINT IS NULL THEN 'handoff_room_not_joined' ELSE d.last_error_code END,
        locked_by = NULL,
        locked_at = NULL,
        lock_expires_at = NULL,
        updated_at = clock.now
    FROM checked CROSS JOIN clock
    WHERE d.id = checked.id
      AND (SELECT all_valid.ok FROM all_valid)
    RETURNING d.id
), paused AS (
    INSERT INTO kakao_room_delivery_pauses (room_id, reason, paused_at)
    SELECT unit.room_id, 'room_not_joined', clock.now
    FROM unit CROSS JOIN clock CROSS JOIN all_valid
    WHERE all_valid.ok AND $5::BIGINT IS NULL
    ON CONFLICT (room_id) DO NOTHING
), unit_updated AS (
    UPDATE alarm_dispatch_send_units u
    SET handoff_request_id = $4,
        handoff_next_check_at = clock.now + ($5::BIGINT * INTERVAL '1 millisecond'),
        handoff_checked_at = CASE WHEN $5::BIGINT IS NULL AND $4::TEXT IS NOT NULL THEN clock.now END
    FROM clock
    WHERE u.id = (SELECT unit.id FROM unit)
      AND (SELECT all_valid.ok FROM all_valid)
)
SELECT checked.id, checked.status, checked.status_matches, checked.owner_matches, checked.version_matches,
       TRUE AS lease_valid, checked.membership_matches, TRUE AS members_non_terminal, TRUE AS request_matches,
       updated.id IS NOT NULL AS applied
FROM checked
LEFT JOIN updated ON updated.id = checked.id
ORDER BY checked.id
