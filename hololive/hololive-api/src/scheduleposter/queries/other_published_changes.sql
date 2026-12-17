SELECT c.post_id, c.item, d.posted_at, c.created_at, c.kind, COALESCE(c.slot, 0), COALESCE(c.target_post_id, 0),
       COALESCE(c.target_item, 0), c.day, c.start_time, COALESCE(c.status, ''), c.source_text, COALESCE(c.title_ko, ''),
       c.with_ko, c.place_ko, c.tags_ko, c.note_ko, c.edited_at, requested.position - 1
FROM unnest($1::bigint[], $2::timestamptz[]) WITH ORDINALITY AS requested(poster_id, extracted_at, position)
JOIN schedule_poster_posts d ON d.matched_poster_id = requested.poster_id AND d.matched_rows_at = requested.extracted_at
JOIN schedule_poster_changes c ON c.post_id = d.post_id AND c.channel_id = d.channel_id
WHERE d.status = 'matched'
  AND c.kind <> 'rejected'
  AND d.post_id < $3
  AND NOT starts_with(d.body, $4)
  AND NOT starts_with(d.body, $5)
  AND NOT (
      starts_with(d.body, $6)
      AND position($7 in split_part(d.body, E'\n', 1)) > 0
  )
ORDER BY requested.position, d.posted_at, d.post_id, c.item
