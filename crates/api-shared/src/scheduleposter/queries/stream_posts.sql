SELECT d.post_id, d.body, d.collab_withdrawn
FROM schedule_posters p
JOIN schedule_poster_posts d ON d.channel_id = p.channel_id
WHERE p.id = $1 AND p.source <> 'collected' AND p.review_status = 'confirmed' AND p.rows_extracted_at = $2
  AND /* fragment:post_window */
  AND d.status <> 'revoked' AND strpos(d.body, $3) > 0
