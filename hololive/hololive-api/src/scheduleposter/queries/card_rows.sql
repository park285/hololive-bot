WITH poster AS (
    SELECT id, week_start, week_end, rows_extracted_at, posted_at, rows_status, rows_day_shift
    FROM schedule_posters
    WHERE id = (
/* fragment:card_poster */

    )
)
SELECT /* fragment:schedule_columns */,
       COALESCE((SELECT t.template FROM member_schedule_card_templates t WHERE t.member_id = $3::integer), $4)
FROM poster
JOIN schedule_poster_rows r ON r.poster_id = poster.id
ORDER BY r.ordinal
