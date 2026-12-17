WITH poster AS (
    SELECT DISTINCT ON (channel_id) id, source, channel_id, week_start, week_end, rows_extracted_at, posted_at, rows_status, rows_day_shift
    FROM schedule_posters
    WHERE channel_id = ANY($1::text[]) AND source <> 'collected' AND /* fragment:published_window */
    ORDER BY channel_id, /* fragment:published_order */
)
SELECT /* fragment:schedule_columns */, requested.position - 1
FROM poster
JOIN unnest($1::text[]) WITH ORDINALITY AS requested(channel, position) ON poster.channel_id = requested.channel
JOIN schedule_poster_rows r ON r.poster_id = poster.id
ORDER BY requested.position, r.ordinal
