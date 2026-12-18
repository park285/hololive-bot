UPDATE schedule_posters
SET rows_status = 'failed', rows_error = $3, updated_at = now()
WHERE id = $1 AND source = 'collected' AND rows_revision = $2 AND review_status = 'confirmed' AND rows_status = 'pending'
