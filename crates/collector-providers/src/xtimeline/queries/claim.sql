SELECT x_user_id, wanted_from, covered_from, newest_entry_id, claimed_at FROM public.x_timeline_claim($1, $2)
