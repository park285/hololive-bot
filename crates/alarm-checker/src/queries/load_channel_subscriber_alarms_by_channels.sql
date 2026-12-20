SELECT room_id, channel_id, host_id
FROM alarms
WHERE channel_id = ANY($1::text[])
  AND alarm_types @> ARRAY[$2::text::alarm_type]
ORDER BY channel_id, created_at, id
