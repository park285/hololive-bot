AND /* fragment:channel_predicate */
  AND s.history_sort_at >= COALESCE($2::timestamptz, '-infinity'::timestamptz)
  AND (s.history_sort_at, s.video_id) < (COALESCE($3::timestamptz, 'infinity'::timestamptz), $4::text)
  AND ($5 = ''
       OR octet_length(COALESCE(NULLIF(s.topic_id, ''), NULLIF(e.topic_id, ''), '')) <>
          char_length(COALESCE(NULLIF(s.topic_id, ''), NULLIF(e.topic_id, ''), ''))
       OR EXISTS (
           SELECT 1
           FROM regexp_split_to_table(
               COALESCE(NULLIF(s.topic_id, ''), NULLIF(e.topic_id, ''), ''),
               ','
           ) AS topic_part(value)
           WHERE lower(btrim(regexp_replace(topic_part.value, '[[:space:]]+', ' ', 'g'))) = $5
       ))
ORDER BY s.history_sort_at DESC,
         s.video_id DESC
LIMIT $6
