WITH corrected AS (
    UPDATE schedule_poster_posts d
    SET body = COALESCE(c.body, d.body), collab_withdrawn = c.body IS NULL,
        status = CASE WHEN c.body IS NULL THEN 'not_relevant' ELSE 'unjudged' END,
        schedule_info = CASE WHEN c.body IS NULL THEN 0 END,
        kind = CASE WHEN c.body IS NULL THEN 'announce' END,
        reason = '', matched_poster_id = NULL, matched_rows_at = NULL
    FROM schedule_posters p, unnest($3::bigint[], $4::text[], $5::text[]) AS c(id, prior, body)
    WHERE p.id = $1 AND p.source <> 'collected' AND p.review_status = 'confirmed' AND p.rows_extracted_at = $2
      AND d.post_id = c.id AND d.channel_id = p.channel_id AND d.body = c.prior AND d.status <> 'revoked'
      AND /* fragment:post_window */
    RETURNING d.post_id, d.channel_id
), cleared AS (
    DELETE FROM schedule_poster_changes c USING corrected a
    WHERE c.post_id = a.post_id AND c.channel_id = a.channel_id
    RETURNING c.channel_id, c.post_id, c.item
), rematch AS (
    UPDATE schedule_poster_posts d
    SET status = 'relevant', reason = '', matched_poster_id = NULL, matched_rows_at = NULL
    WHERE d.matched_poster_id = $1 AND d.matched_rows_at = $2 AND d.status = 'matched'
      AND NOT EXISTS (SELECT FROM corrected a WHERE (a.channel_id, a.post_id) = (d.channel_id, d.post_id))
      AND EXISTS (
          SELECT FROM schedule_poster_changes c
          JOIN cleared a ON (c.channel_id, c.target_post_id, c.target_item) = (a.channel_id, a.post_id, a.item)
          WHERE c.channel_id = d.channel_id AND c.post_id = d.post_id
      )
)
SELECT DISTINCT channel_id FROM corrected
