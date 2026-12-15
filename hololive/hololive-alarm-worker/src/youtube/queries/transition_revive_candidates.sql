WITH clock AS MATERIALIZED (
    SELECT sampled.at,
           sampled.at - $2::bigint * INTERVAL '1 millisecond' AS lock_cutoff,
           sampled.at - $3::bigint * INTERVAL '1 millisecond' AS fresh_cutoff
    FROM (SELECT clock_timestamp() AS at) AS sampled
)
SELECT delivery.id,
       delivery.outbox_id,
       delivery.room_id,
       delivery.status,
       delivery.attempt_count,
       delivery.next_attempt_at,
       delivery.created_at,
       delivery.locked_at,
       delivery.locked_by,
       delivery.sent_at,
       COALESCE(delivery.error, '') AS error,
       delivery.row_version,
       outbox.kind,
       outbox.channel_id,
       outbox.content_id,
       outbox.payload::text AS payload,
       outbox.created_at AS outbox_created_at,
       outbox.sent_at AS outbox_sent_at,
       (SELECT at FROM clock) AS checked_at
FROM youtube_notification_delivery AS delivery
JOIN youtube_notification_outbox AS outbox ON outbox.id = delivery.outbox_id
WHERE delivery.status = $1
  AND ($9::timestamptz IS NULL OR (delivery.created_at, delivery.id) > ($9, $10::bigint))
  AND (delivery.locked_at IS NULL OR delivery.locked_at < (SELECT lock_cutoff FROM clock))
  AND outbox.created_at >= (SELECT fresh_cutoff FROM clock)
  AND outbox.sent_at IS NULL
  AND COALESCE(delivery.error, '') <> ALL($5::text[])
  AND NOT starts_with(COALESCE(delivery.error, ''), $6)
  AND NOT (
      starts_with(delivery.room_id, $7)
      AND COALESCE(delivery.error, '') = ANY($8::text[])
  )
  AND NOT EXISTS (SELECT 1 FROM kakao_room_delivery_pauses pause WHERE pause.room_id = delivery.room_id)
ORDER BY delivery.created_at, delivery.id
LIMIT $4
FOR UPDATE OF delivery SKIP LOCKED;
