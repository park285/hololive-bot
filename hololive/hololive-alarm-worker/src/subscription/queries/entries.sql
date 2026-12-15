WITH room_pairs AS (
    /* fragment:room_pairs */
    ORDER BY room_id, channel_id
    LIMIT $1
),
kakao_room_names AS (
    SELECT DISTINCT ON (room_id) room_id, room_name
    FROM alarms
    WHERE room_id IN (SELECT room_id FROM room_pairs)
      AND room_name IS NOT NULL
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
LEFT JOIN (
    SELECT DISTINCT ON (channel_id) channel_id,
           COALESCE(NULLIF(short_korean_name, ''), NULLIF(korean_name, ''), english_name) AS display_name
    FROM members
    WHERE channel_id IN (SELECT channel_id FROM room_pairs)
    ORDER BY channel_id, id
) AS m ON m.channel_id = p.channel_id
ORDER BY p.room_id, p.channel_id
