SELECT a.channel_id,
       a.host_id,
       a.alarm_types::text[] AS kinds,
       COALESCE(NULLIF(btrim(m.display_name), ''), a.channel_id) AS member_name
FROM alarms AS a
LEFT JOIN LATERAL (
    SELECT COALESCE(NULLIF(members.short_korean_name, ''), NULLIF(members.korean_name, ''), members.english_name) AS display_name
    FROM members
    WHERE members.channel_id = a.channel_id
    ORDER BY members.id
    LIMIT 1
) AS m ON true
WHERE a.room_id = $1
ORDER BY a.created_at, a.id
