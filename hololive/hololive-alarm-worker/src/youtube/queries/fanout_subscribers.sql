SELECT room_id, host_id
FROM alarms
WHERE channel_id = $1
  AND alarm_types @> ARRAY[$2::text::alarm_type]
ORDER BY created_at ASC
