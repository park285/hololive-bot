INSERT INTO schedule_posters (
    id, source, channel_id, x_user_id, post_url, image_url, posted_at, text_excerpt,
    review_status, week_start, week_end, reviewed_at, reviewed_by, review_requested_at,
    rows_status, rows_error, rows_extracted_at, rows_day_shift
)
VALUES (
    $1, 'collected', $2, '', $3, '', now(), '',
    'confirmed', $4::date, $5::date, now(), 'auto', NULL,
    'succeeded', '', now(), 0
)
ON CONFLICT (id) DO UPDATE
SET post_url = EXCLUDED.post_url,
    review_status = 'confirmed',
    week_start = EXCLUDED.week_start,
    week_end = EXCLUDED.week_end,
    reviewed_at = CASE WHEN schedule_posters.review_status = 'confirmed' THEN schedule_posters.reviewed_at ELSE now() END,
    reviewed_by = CASE WHEN schedule_posters.review_status = 'confirmed' THEN schedule_posters.reviewed_by ELSE 'auto' END,
    rows_status = 'succeeded',
    rows_error = '',
    rows_extracted_at = now(),
    rows_day_shift = 0,
    rows_revision = schedule_posters.rows_revision + 1,
    revision = CASE WHEN schedule_posters.review_status = 'confirmed' THEN schedule_posters.revision ELSE schedule_posters.revision + 1 END,
    updated_at = now()
WHERE schedule_posters.source = 'collected'
  AND schedule_posters.review_status IN ('confirmed', 'expired')
RETURNING id
