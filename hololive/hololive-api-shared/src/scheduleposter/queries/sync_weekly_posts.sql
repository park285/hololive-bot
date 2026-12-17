WITH poster AS (
    SELECT id, channel_id, posted_at, week_start, week_end
    FROM schedule_posters
    WHERE id = $1 AND source <> 'collected' AND review_status = 'confirmed' AND rows_extracted_at = $2 AND rows_status <> 'pending'
      AND posted_at < $5 AND ($5::timestamptz AT TIME ZONE 'Asia/Tokyo')::date BETWEEN week_start AND week_end
), incoming AS (
    SELECT d.post_id, d.body, p.channel_id
    FROM poster p
    CROSS JOIN unnest($3::bigint[], $4::text[]) AS d(post_id, body)
), refreshed AS (
    UPDATE schedule_poster_posts e
    SET body = d.body
    FROM incoming d
    WHERE (e.post_id, e.channel_id) = (d.post_id, d.channel_id)
      AND e.status = 'matched' AND e.matched_poster_id = $1 AND e.matched_rows_at = $2
      AND starts_with(e.body, $7) AND e.body <> d.body
      AND substr(e.body, strpos(e.body, E'\n')) = substr(d.body, strpos(d.body, E'\n'))
    RETURNING e.post_id
), stored AS (
    INSERT INTO schedule_poster_posts AS e (post_id, channel_id, posted_at, body, status, schedule_info, kind)
    SELECT d.post_id, d.channel_id, $5, d.body, 'relevant', 1, 'announce'
    FROM incoming d
    WHERE NOT EXISTS (SELECT FROM refreshed r WHERE r.post_id = d.post_id)
    ON CONFLICT (post_id, channel_id) DO UPDATE
    SET body = EXCLUDED.body, status = 'relevant', reason = '', matched_poster_id = NULL, matched_rows_at = NULL,
        posted_at = CASE WHEN e.posted_at <= (SELECT posted_at FROM poster) THEN EXCLUDED.posted_at ELSE e.posted_at END
    WHERE starts_with(e.body, $7) AND e.status <> 'revoked'
      AND (e.body <> EXCLUDED.body OR e.status = 'not_relevant'
           OR e.posted_at <= (SELECT posted_at FROM poster))
    RETURNING e.post_id, e.channel_id
), withdrawn AS (
    UPDATE schedule_poster_posts d
    SET status = 'not_relevant', reason = '', matched_poster_id = NULL, matched_rows_at = NULL
    FROM poster p
    WHERE d.channel_id = p.channel_id AND d.post_id >= $8 AND starts_with(d.body, $7)
      AND d.status IN ('relevant', 'matched', 'match_failed')
      AND /* fragment:post_window */
      AND d.post_id <> ALL($6::bigint[])
      AND NOT EXISTS (SELECT FROM incoming i WHERE i.post_id = d.post_id)
    RETURNING d.post_id, d.channel_id
), changed AS (
    SELECT post_id, channel_id FROM stored
    UNION ALL
    SELECT post_id, channel_id FROM withdrawn
), cleared AS (
    DELETE FROM schedule_poster_changes c
    USING changed
    WHERE c.post_id = changed.post_id AND c.channel_id = changed.channel_id
    RETURNING c.post_id, c.channel_id, c.item
), rematch AS (
    UPDATE schedule_poster_posts d
    SET status = 'relevant', reason = '', matched_poster_id = NULL, matched_rows_at = NULL
    WHERE d.matched_poster_id = $1 AND d.matched_rows_at = $2 AND d.status = 'matched'
      AND NOT EXISTS (SELECT FROM changed a WHERE a.channel_id = d.channel_id AND a.post_id = d.post_id)
      AND EXISTS (
          SELECT FROM schedule_poster_changes c
          JOIN cleared a ON (c.channel_id, c.target_post_id, c.target_item) = (a.channel_id, a.post_id, a.item)
          WHERE c.channel_id = d.channel_id AND c.post_id = d.post_id
      )
)
SELECT count(*) + (SELECT count(*) FROM refreshed), (SELECT channel_id FROM poster) FROM changed
