WITH target AS (
    SELECT a.id,
           ARRAY(
               SELECT kind
               FROM unnest(a.alarm_types) AS kind
               WHERE kind <> ALL ($4::text[]::alarm_type[])
               ORDER BY kind
           ) AS remaining
    FROM alarms AS a
    WHERE a.room_id = $1
      AND a.channel_id = $2
      AND a.host_id = $3
      AND a.alarm_types && $4::text[]::alarm_type[]
    FOR UPDATE
),
dropped AS (
    DELETE FROM alarms AS a
    USING target AS t
    WHERE a.id = t.id
      AND cardinality(t.remaining) = 0
    RETURNING a.id
),
trimmed AS (
    UPDATE alarms AS a
    SET alarm_types = t.remaining
    FROM target AS t
    WHERE a.id = t.id
      AND cardinality(t.remaining) > 0
    RETURNING a.id
)
SELECT EXISTS (SELECT 1 FROM dropped) OR EXISTS (SELECT 1 FROM trimmed) AS removed
