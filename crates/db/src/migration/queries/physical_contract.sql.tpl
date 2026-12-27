SELECT coalesce(bool_and(ok IS TRUE), false),
       coalesce(array_agg(name ORDER BY name) FILTER (WHERE ok IS NOT TRUE), '{}')
FROM ({{checks}}) AS checks(name, ok)
