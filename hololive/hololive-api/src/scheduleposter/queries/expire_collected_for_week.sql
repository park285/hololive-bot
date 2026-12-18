WITH expired AS (
    UPDATE schedule_posters
    SET review_status = 'expired', rows_status = 'pending', rows_error = '',
        rows_extracted_at = NULL, rows_revision = rows_revision + 1,
        revision = revision + 1, updated_at = now()
    WHERE channel_id = $1 AND source = 'collected' AND review_status = 'confirmed'
      AND week_start >= $2::date AND week_end <= $3::date
    RETURNING id
), cleared AS (
    DELETE FROM schedule_poster_rows
    WHERE poster_id IN (SELECT id FROM expired)
)
SELECT count(*) FROM expired
