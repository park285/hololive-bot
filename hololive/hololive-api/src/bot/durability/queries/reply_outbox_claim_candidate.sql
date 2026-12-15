SELECT CASE WHEN {{reply_is_head}} THEN candidate.id END
{{reply_due_relation}}
ORDER BY candidate.available_at, candidate.id
