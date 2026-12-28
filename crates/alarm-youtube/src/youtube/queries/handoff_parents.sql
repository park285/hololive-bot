SELECT DISTINCT outbox_id
FROM youtube_notification_delivery
WHERE id = ANY($1::bigint[])
ORDER BY outbox_id;
