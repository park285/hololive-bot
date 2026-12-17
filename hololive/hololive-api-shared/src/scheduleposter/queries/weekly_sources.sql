SELECT id,
       CASE WHEN review_status = 'confirmed' AND rows_status <> 'pending'
            THEN rows_extracted_at END AS current_extraction,
       post_url
FROM schedule_posters
WHERE id = ANY($1::bigint[])
