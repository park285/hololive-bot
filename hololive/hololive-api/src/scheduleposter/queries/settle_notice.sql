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
      AND (n.lease_until IS NULL OR n.lease_until < now())
      AND /* fragment:current_change */

)
SELECT id FROM primary_notice
