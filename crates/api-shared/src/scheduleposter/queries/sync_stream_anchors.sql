WITH synced AS (
    UPDATE schedule_poster_posts d
    SET body = c.body
    FROM schedule_posters p,
         jsonb_to_recordset($3::jsonb) AS c(
             id bigint, prior text, body text, item integer, source_text text, with_ko text[], place_ko text
         )
    WHERE p.id = $1 AND p.source <> 'collected' AND p.review_status = 'confirmed' AND p.rows_extracted_at = $2
      AND d.post_id = c.id AND d.channel_id = p.channel_id AND d.body = c.prior
      AND d.status = 'matched' AND d.matched_poster_id = $1 AND d.matched_rows_at = $2
      AND /* fragment:post_window */
    RETURNING d.post_id, d.channel_id, c.item, c.source_text, c.with_ko, c.place_ko
), updated AS (
    UPDATE schedule_poster_changes ch
    SET source_text = CASE WHEN a.source_text <> '' THEN a.source_text ELSE ch.source_text END,
        with_ko = a.with_ko,
        place_ko = a.place_ko,
        created_at = GREATEST(ch.created_at + interval '1 microsecond', clock_timestamp())
    FROM synced a
    WHERE ch.post_id = a.post_id AND ch.channel_id = a.channel_id
      AND a.item IS NOT NULL AND ch.item = a.item
      AND ch.kind IN ('added', 'content_changed', 'confirmed', 'time_changed', 'moved', 'tentative')
      AND ch.title_ko IS NOT NULL
      AND ch.edited_at IS NULL
      AND (
          ch.with_ko IS DISTINCT FROM a.with_ko
          OR ch.place_ko IS DISTINCT FROM a.place_ko
          OR (a.source_text <> '' AND ch.source_text IS DISTINCT FROM a.source_text)
      )
)
SELECT DISTINCT channel_id FROM synced
