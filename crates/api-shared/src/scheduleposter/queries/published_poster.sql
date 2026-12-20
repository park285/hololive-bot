SELECT id
FROM schedule_posters
WHERE channel_id = $1 AND /* fragment:published_window */
ORDER BY /* fragment:published_order */
LIMIT 1
