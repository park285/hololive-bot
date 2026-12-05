WITH room_pairs AS (
    SELECT DISTINCT room_id, channel_id
    FROM alarms
),
kakao_room_names AS (
    SELECT DISTINCT ON (room_id) room_id, room_name
    FROM alarms
    WHERE room_name IS NOT NULL
      AND btrim(room_name) <> ''
      AND room_name <> room_id
    ORDER BY room_id, room_name_updated_at DESC, id DESC
)
SELECT p.room_id,
       COALESCE(NULLIF(COALESCE(d.display_name, k.room_name, ''), ''), p.room_id) AS room_name,
       p.channel_id,
       COALESCE(m.display_name, '') AS member_name
FROM room_pairs AS p
LEFT JOIN alarm_room_display_names AS d ON d.room_id = p.room_id
LEFT JOIN kakao_room_names AS k ON k.room_id = p.room_id
LEFT JOIN LATERAL (
    SELECT COALESCE(NULLIF(members.short_korean_name, ''), NULLIF(members.korean_name, ''), members.english_name) AS display_name
    FROM members
    WHERE members.channel_id = p.channel_id
    ORDER BY members.id
    LIMIT 1
) AS m ON true
ORDER BY p.room_id, p.channel_id
