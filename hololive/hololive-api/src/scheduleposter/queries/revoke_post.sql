WITH target AS (
    SELECT d.post_id, d.channel_id, d.status, p.review_status
    FROM schedule_posters p
    JOIN schedule_poster_posts d ON d.channel_id = p.channel_id
    WHERE p.id = $1 AND p.source <> 'collected' AND d.post_id = $2
      AND /* fragment:post_window */

    FOR UPDATE OF d
), revoked AS (
    UPDATE schedule_poster_posts d
    SET status = 'revoked', reason = '', matched_poster_id = NULL, matched_rows_at = NULL
    FROM target
    WHERE d.post_id = target.post_id AND d.channel_id = target.channel_id AND target.review_status = 'confirmed'
      AND target.status IN ('relevant', 'matched', 'match_failed')
    RETURNING d.post_id, d.channel_id, d.body
), rematch AS (
    UPDATE schedule_poster_posts d
    SET status = 'relevant', reason = '', matched_poster_id = NULL, matched_rows_at = NULL
    FROM revoked a
    WHERE a.post_id >= $3 AND starts_with(a.body, $4)
      AND d.channel_id = a.channel_id AND d.post_id <> a.post_id
      AND d.matched_poster_id = $1 AND d.status = 'matched'
      AND EXISTS (
          SELECT FROM schedule_poster_changes c
          WHERE c.channel_id = d.channel_id AND c.post_id = d.post_id AND c.target_post_id = a.post_id
      )
)
SELECT (SELECT review_status FROM schedule_posters WHERE id = $1), (SELECT status FROM target), EXISTS (SELECT 1 FROM revoked), (SELECT channel_id FROM target)
