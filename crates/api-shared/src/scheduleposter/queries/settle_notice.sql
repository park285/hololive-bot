WITH primary_notice AS (
    UPDATE schedule_poster_notices n
    SET status = $2, rooms = $3, settled_at = now(), lease_until = NULL
    WHERE n.id = $1
      AND n.status = 'pending'
      AND n.lease_until = $7
      AND n.lease_until >= now()
    RETURNING n.id
),
absorbed_changes AS (
    UPDATE schedule_poster_notices n
    SET status = $2, rooms = $3, settled_at = now(), lease_until = NULL
    WHERE EXISTS (SELECT 1 FROM primary_notice)
      AND $2 = 'sent'
      AND $8::boolean
      AND n.id <> $1
      AND n.status = 'pending'
      AND n.kind = 'changed'
      AND n.channel_id = $4
      AND n.poster_id = $5
      AND n.created_at <= $6
      AND ($9::timestamptz IS NULL OR EXISTS (SELECT FROM schedule_posters p WHERE p.id = n.poster_id AND p.rows_extracted_at = $9))
      AND ($10::bigint[] IS NULL OR n.post_id = ANY($10))
      AND ($11::jsonb IS NULL OR $11 -> n.post_id::text = (
          SELECT /* fragment:notice_revision */
          FROM schedule_poster_posts d
          WHERE d.post_id = n.post_id AND d.channel_id = n.channel_id
      ))
      AND (n.lease_until IS NULL OR n.lease_until < now())
      AND /* fragment:current_change */

)
SELECT id FROM primary_notice
