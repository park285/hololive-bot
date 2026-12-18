review_status = 'confirmed' AND rows_extracted_at IS NOT NULL
AND week_start + rows_day_shift <= $2::date + 7 AND week_end + rows_day_shift >= $2::date
