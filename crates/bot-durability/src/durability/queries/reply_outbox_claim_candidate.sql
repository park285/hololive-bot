SELECT CASE WHEN (?2 IS NULL OR instr(candidate.room_id, ?2) = 1)
                 AND {{reply_is_head}} THEN candidate.id END
{{reply_due_relation}}
ORDER BY candidate.available_at, candidate.id
