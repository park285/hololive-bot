SELECT id::bigint,
       COALESCE(channel_id, ''),
       COALESCE(NULLIF(short_korean_name, ''), NULLIF(korean_name, ''), english_name),
       COALESCE(photo, ''),
       to_char(birthday, 'YYYY-MM-DD'),
       to_char(debut_date, 'YYYY-MM-DD')
FROM members
WHERE EXTRACT(MONTH FROM debut_date) = $1::int
  AND EXTRACT(DAY FROM debut_date) = $2::int
  AND EXTRACT(YEAR FROM debut_date) < $3::int
  AND status = 'active'
ORDER BY id
