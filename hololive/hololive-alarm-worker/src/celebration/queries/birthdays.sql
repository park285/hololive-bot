SELECT id::bigint,
       COALESCE(channel_id, ''),
       COALESCE(NULLIF(short_korean_name, ''), NULLIF(korean_name, ''), english_name),
       COALESCE(photo, ''),
       to_char(birthday, 'YYYY-MM-DD'),
       to_char(debut_date, 'YYYY-MM-DD')
FROM members
WHERE EXTRACT(MONTH FROM birthday) = $1::int
  AND EXTRACT(DAY FROM birthday) = $2::int
  AND status = 'active'
ORDER BY id
