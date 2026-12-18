SELECT DISTINCT room_id, channel_id
FROM alarms
WHERE (room_id, channel_id) > ($2, $3)
