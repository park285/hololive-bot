INSERT INTO alarms AS a (room_id, user_id, channel_id, room_name, user_name, alarm_types, host_id)
VALUES ($1, $2, $3, $4, $5, $6::text[]::alarm_type[], $7)
ON CONFLICT (room_id, channel_id, host_id) DO UPDATE
SET alarm_types = ARRAY(
        SELECT DISTINCT kind
        FROM unnest(a.alarm_types || EXCLUDED.alarm_types) AS kind
        ORDER BY kind
    ),
    room_name = COALESCE(NULLIF(EXCLUDED.room_name, ''), a.room_name),
    room_name_updated_at = CASE
        WHEN COALESCE(NULLIF(EXCLUDED.room_name, ''), a.room_name) IS DISTINCT FROM a.room_name THEN now()
        ELSE a.room_name_updated_at
    END,
    user_name = COALESCE(NULLIF(EXCLUDED.user_name, ''), a.user_name),
    user_id = COALESCE(NULLIF(EXCLUDED.user_id, ''), a.user_id)
RETURNING old.alarm_types IS NULL OR NOT old.alarm_types @> $6::text[]::alarm_type[] AS added
