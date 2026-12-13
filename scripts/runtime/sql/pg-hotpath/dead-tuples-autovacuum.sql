SELECT
    'table' AS section,
    stats.schemaname,
    stats.relname,
    pg_size_pretty(pg_total_relation_size(stats.relid)) AS total_size,
    stats.n_live_tup,
    stats.n_dead_tup,
    stats.n_tup_ins,
    stats.n_tup_upd,
    stats.n_tup_hot_upd,
    stats.n_tup_newpage_upd,
    stats.n_tup_del,
    stats.n_mod_since_analyze,
    stats.n_ins_since_vacuum,
    COALESCE(
        ROUND(
            100.0 * stats.n_dead_tup
            / NULLIF(stats.n_live_tup + stats.n_dead_tup, 0),
            2
        ),
        0
    ) AS dead_tuple_pct,
    COALESCE(
        ROUND(
            100.0 * stats.n_tup_hot_upd / NULLIF(stats.n_tup_upd, 0),
            2
        ),
        0
    ) AS hot_update_pct,
    COALESCE(
        ROUND(
            100.0 * stats.n_tup_newpage_upd / NULLIF(stats.n_tup_upd, 0),
            2
        ),
        0
    ) AS newpage_update_pct,
    stats.vacuum_count,
    stats.autovacuum_count,
    stats.analyze_count,
    stats.autoanalyze_count,
    stats.last_vacuum,
    stats.last_autovacuum,
    stats.last_analyze,
    stats.last_autoanalyze,
    relation.reloptions
FROM pg_stat_user_tables AS stats
JOIN pg_class AS relation ON relation.oid = stats.relid
WHERE stats.schemaname = 'public'
  AND stats.relname IN (
/* fragment:hot_tables */
)
ORDER BY stats.n_dead_tup DESC, stats.n_tup_upd DESC, stats.relname;

SELECT
    'toast' AS section,
    stats.schemaname,
    stats.relname,
    toast.relname AS toast_relname,
    pg_size_pretty(pg_total_relation_size(toast.relid)) AS toast_total_size,
    toast.n_live_tup,
    toast.n_dead_tup,
    COALESCE(
        ROUND(
            100.0 * toast.n_dead_tup
            / NULLIF(toast.n_live_tup + toast.n_dead_tup, 0),
            2
        ),
        0
    ) AS dead_tuple_pct,
    toast.n_tup_ins,
    toast.n_tup_del,
    toast.n_ins_since_vacuum,
    toast.vacuum_count,
    toast.autovacuum_count,
    toast.last_vacuum,
    toast.last_autovacuum,
    toast_relation.reloptions AS toast_reloptions
FROM pg_stat_user_tables AS stats
JOIN pg_class AS relation ON relation.oid = stats.relid
JOIN pg_stat_all_tables AS toast ON toast.relid = relation.reltoastrelid
JOIN pg_class AS toast_relation ON toast_relation.oid = toast.relid
WHERE stats.schemaname = 'public'
  AND stats.relname IN (
/* fragment:hot_tables */
)
ORDER BY toast.n_dead_tup DESC, stats.relname;

SELECT
    'index' AS section,
    indexes.schemaname,
    indexes.relname,
    indexes.indexrelname,
    indexes.idx_scan,
    indexes.last_idx_scan,
    indexes.idx_tup_read,
    indexes.idx_tup_fetch,
    pg_size_pretty(pg_relation_size(indexes.indexrelid)) AS index_size
FROM pg_stat_user_indexes AS indexes
WHERE indexes.schemaname = 'public'
  AND indexes.relname IN (
/* fragment:hot_tables */
)
ORDER BY indexes.relname, indexes.idx_scan, indexes.indexrelname;

SELECT
    'transaction' AS section,
    pid,
    usename,
    application_name,
    backend_type,
    state,
    clock_timestamp() - xact_start AS transaction_age,
    clock_timestamp() - state_change AS state_age,
    backend_xid,
    backend_xmin,
    age(backend_xmin) AS xmin_age,
    wait_event_type,
    wait_event
FROM pg_stat_activity
WHERE datname = current_database()
  AND pid <> pg_backend_pid()
  AND (xact_start IS NOT NULL OR backend_xmin IS NOT NULL)
ORDER BY xact_start NULLS LAST, pid
LIMIT 20;
