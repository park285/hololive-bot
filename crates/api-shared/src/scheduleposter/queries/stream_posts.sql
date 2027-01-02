SELECT d.post_id, d.body, d.collab_withdrawn, d.status, d.posted_at,
       COALESCE(d.matched_poster_id = p.id AND d.matched_rows_at = p.rows_extracted_at, false)
FROM schedule_posters p
JOIN schedule_poster_posts d ON d.channel_id = p.channel_id
WHERE p.id = $1 AND p.source <> 'collected' AND p.review_status = 'confirmed' AND p.rows_extracted_at = $2
  AND /* fragment:post_window */
  AND strpos(d.body, $3) > 0
