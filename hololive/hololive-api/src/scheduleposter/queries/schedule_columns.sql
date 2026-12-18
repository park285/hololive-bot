poster.id, poster.week_start, poster.week_end, poster.rows_extracted_at, poster.posted_at,
poster.rows_status = 'pending', poster.rows_day_shift, poster.source = 'collected',
r.ordinal, r.day, COALESCE(r.start_time, ''), COALESCE(r.end_time, ''), r.tz, r.source_zone, r.status,
r.source_text, r.badges, r.title_ko, r.with_ko, r.place_ko, r.tags_ko, r.note_ko, r.edited_at, r.doubt_ko
