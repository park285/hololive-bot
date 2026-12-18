SELECT review_status, rows_status, revision, rows_revision
FROM schedule_posters p
WHERE p.id = $1 AND p.source = 'collected'
FOR UPDATE
