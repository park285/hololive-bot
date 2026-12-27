BEGIN READ ONLY;
SET LOCAL search_path = pg_catalog;
SET LOCAL statement_timeout = '30s';
SET LOCAL lock_timeout = '3s';

WITH inventory AS (
    SELECT r.region, c.applied_seq, t.cutoff_at,
           count(o.seq) AS total_rows,
           count(*) FILTER (
               WHERE o.published_at < t.cutoff_at AND o.seq <= c.applied_seq
           ) AS expired_applied,
           count(*) FILTER (
               WHERE o.published_at < t.cutoff_at AND (o.seq <= c.applied_seq) IS NOT TRUE
           ) AS expired_protected
    FROM public.event_grade_regions r
    LEFT JOIN public.event_grade_consumer_offsets c ON c.region = r.region
    LEFT JOIN public.event_grade_observations o ON o.region = r.region
    CROSS JOIN (SELECT statement_timestamp() - interval '30 days' AS cutoff_at) t
    GROUP BY r.region, c.applied_seq, t.cutoff_at
)
SELECT i.region, statement_timestamp() AS checked_at, i.cutoff_at, i.applied_seq,
       i.total_rows, b.examined_rows, i.expired_applied,
       cardinality(b.delete_seqs) AS would_delete,
       i.expired_applied - cardinality(b.delete_seqs) AS expired_deferred,
       i.expired_protected, b.delete_seqs
FROM inventory i
CROSS JOIN LATERAL (
    SELECT count(*) AS examined_rows,
           coalesce(array_agg(seq ORDER BY seq) FILTER (WHERE published_at < i.cutoff_at),
                    ARRAY[]::bigint[]) AS delete_seqs
    FROM (
        SELECT e.seq, e.published_at
        FROM public.event_grade_observations e
        WHERE e.region = i.region AND e.seq <= i.applied_seq
        ORDER BY e.seq
        LIMIT 100
    ) oldest
) b
ORDER BY i.region;

ROLLBACK;
