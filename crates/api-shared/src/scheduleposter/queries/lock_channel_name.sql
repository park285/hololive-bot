SELECT pg_advisory_xact_lock(hashtextextended(concat_ws(E'\\x1f', 'schedule_poster_confirm', $1::text), 0))
