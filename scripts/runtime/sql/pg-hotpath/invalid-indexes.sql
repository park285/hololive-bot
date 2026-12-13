SELECT
    n.nspname AS schema_name,
    c.relname AS index_name,
    i.indisready,
    i.indisvalid
FROM pg_class c
JOIN pg_namespace n ON n.oid = c.relnamespace
JOIN pg_index i ON i.indexrelid = c.oid
WHERE NOT i.indisvalid OR NOT i.indisready
ORDER BY n.nspname, c.relname;
