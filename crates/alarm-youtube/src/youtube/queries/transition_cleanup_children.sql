WITH locked AS MATERIALIZED (
    SELECT id, status
    FROM youtube_notification_delivery
    WHERE outbox_id = ANY($1::bigint[])
    FOR UPDATE SKIP LOCKED
)
SELECT delivery.outbox_id,
       COALESCE(locked.status, delivery.status) AS status,
       outbox.kind,
       outbox.content_id,
       outbox.payload::text AS payload,
       delivery.room_id,
       locked.id IS NOT NULL AS locked
FROM youtube_notification_delivery AS delivery
JOIN youtube_notification_outbox AS outbox ON outbox.id = delivery.outbox_id
LEFT JOIN locked ON locked.id = delivery.id
WHERE delivery.outbox_id = ANY($1::bigint[])
ORDER BY delivery.outbox_id, delivery.id;