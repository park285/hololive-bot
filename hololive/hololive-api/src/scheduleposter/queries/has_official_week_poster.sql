SELECT EXISTS (
    SELECT 1
    FROM schedule_posters confirmed
    WHERE confirmed.channel_id = $1
      AND confirmed.source <> 'collected'
      AND confirmed.review_status = 'confirmed'
      AND confirmed.rows_extracted_at IS NOT NULL
      AND confirmed.week_start + confirmed.rows_day_shift <= $3::date
      AND confirmed.week_end + confirmed.rows_day_shift >= $2::date
      AND NOT (
          confirmed.week_start < confirmed.week_end AND $2::date < $3::date
          AND (
              confirmed.week_end + confirmed.rows_day_shift = $2::date
              OR confirmed.week_start + confirmed.rows_day_shift = $3::date
          )
      )
)
