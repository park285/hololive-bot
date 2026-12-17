week_start + rows_day_shift > $2::date,
source = 'collected',
CASE WHEN week_start + rows_day_shift <= $2::date THEN week_start END DESC,
week_start, posted_at DESC, id DESC
