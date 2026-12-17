WITH poster AS (
    SELECT DISTINCT ON (channel_id, week_start, week_end)
           id, source, channel_id, week_start, week_end, rows_extracted_at, posted_at, rows_status, rows_day_shift
    FROM schedule_posters
    WHERE channel_id <> $1
      AND source <> 'collected'
      AND review_status = 'confirmed'
      AND rows_extracted_at IS NOT NULL
      AND week_start + rows_day_shift <= $3::date + 1
      AND week_end + rows_day_shift >= $2::date - 1
    ORDER BY channel_id, week_start, week_end, posted_at DESC, id DESC
)
SELECT /* fragment:schedule_columns */, poster.channel_id
FROM poster
JOIN schedule_poster_rows r ON r.poster_id = poster.id
ORDER BY poster.channel_id, poster.id, r.ordinal
