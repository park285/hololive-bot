jsonb_build_array(
    to_jsonb(d),
    COALESCE((SELECT jsonb_agg(to_jsonb(c) ORDER BY c.item)
              FROM schedule_poster_changes c
              WHERE c.post_id = d.post_id AND c.channel_id = d.channel_id), '[]'::jsonb)
)
