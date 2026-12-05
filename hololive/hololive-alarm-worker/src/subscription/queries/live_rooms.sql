SELECT DISTINCT a.room_id COLLATE "C" AS room_id
FROM alarms AS a
WHERE a.channel_id = $1
  AND a.alarm_types @> ARRAY['LIVE'::alarm_type]
  AND NOT EXISTS (
      SELECT 1
      FROM kakao_room_delivery_pauses AS p
      WHERE p.room_id = a.room_id
  )
ORDER BY 1
