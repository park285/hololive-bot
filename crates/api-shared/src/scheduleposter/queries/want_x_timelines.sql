INSERT INTO public.x_timeline_targets (x_user_id, wanted_from, wanted_until)
SELECT wanted.x_user_id, $2, $3
FROM unnest($1::text[]) AS wanted(x_user_id)
ON CONFLICT (x_user_id) DO UPDATE
SET wanted_from = EXCLUDED.wanted_from,
    wanted_until = EXCLUDED.wanted_until
