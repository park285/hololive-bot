SELECT EXISTS (
           SELECT 1
           FROM schedule_posters confirmed
           WHERE confirmed.channel_id = $2
             AND confirmed.source <> 'collected'
             AND confirmed.review_status = 'confirmed'
             AND confirmed.rows_extracted_at IS NOT NULL
             AND confirmed.week_start + confirmed.rows_day_shift <= $4::date
             AND confirmed.week_end + confirmed.rows_day_shift >= $3::date
             AND NOT (
                 confirmed.week_start < confirmed.week_end AND $3::date < $4::date
                 AND (
                     confirmed.week_end + confirmed.rows_day_shift = $3::date
                     OR confirmed.week_start + confirmed.rows_day_shift = $4::date
                 )
             )
       ),
       p.review_status,
       p.rows_status,
       p.revision,
       p.rows_revision,
       p.rows_extracted_at
FROM (SELECT $1::bigint AS id) target
LEFT JOIN schedule_posters p ON p.id = target.id AND p.source = 'collected'
