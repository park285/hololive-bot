WITH required(index_name) AS (
    VALUES
        ('idx_alarm_dispatch_deliveries_due'),
        ('idx_alarm_dispatch_deliveries_send_unit'),
        ('idx_alarm_dispatch_deliveries_send_unit_due'),
        ('idx_yno_pending_due_created_id')
),
observed AS (
    SELECT
        index_class.relname AS index_name,
        table_namespace.nspname AS table_schema,
        table_class.relname AS table_name,
        access_method.amname AS access_method,
        index_meta.indisready,
        index_meta.indisvalid,
        index_meta.indisunique,
        index_meta.indisprimary,
        index_meta.indisexclusion,
        index_meta.indnkeyatts,
        index_meta.indnatts,
        ARRAY(
            SELECT pg_get_indexdef(index_meta.indexrelid, key_position, true)
            FROM generate_series(1, index_meta.indnkeyatts::integer) AS key_position
            ORDER BY key_position
        ) AS key_definitions,
        pg_get_expr(index_meta.indpred, index_meta.indrelid) AS predicate
    FROM pg_class index_class
    JOIN pg_namespace index_namespace ON index_namespace.oid = index_class.relnamespace
    JOIN pg_index index_meta ON index_meta.indexrelid = index_class.oid
    JOIN pg_class table_class ON table_class.oid = index_meta.indrelid
    JOIN pg_namespace table_namespace ON table_namespace.oid = table_class.relnamespace
    JOIN pg_am access_method ON access_method.oid = index_class.relam
    WHERE index_namespace.nspname = 'public'
      AND index_class.relname IN (
        'idx_alarm_dispatch_deliveries_due',
        'idx_alarm_dispatch_deliveries_send_unit',
        'idx_alarm_dispatch_deliveries_send_unit_due',
        'idx_yno_pending_due_created_id'
      )
),
checked AS (
    SELECT
        required.index_name,
        COALESCE(observed.indisready, false) AS indisready,
        COALESCE(observed.indisvalid, false) AS indisvalid,
        COALESCE(
            observed.table_schema = 'public'
            AND observed.access_method = 'btree'
            AND observed.indnatts = observed.indnkeyatts
            AND NOT observed.indisunique
            AND NOT observed.indisprimary
            AND NOT observed.indisexclusion
            AND CASE required.index_name
                WHEN 'idx_alarm_dispatch_deliveries_due' THEN
                    observed.table_name = 'alarm_dispatch_deliveries'
                    AND observed.indnkeyatts = 2
                    AND observed.key_definitions = ARRAY['next_attempt_at', 'id']::text[]
                    AND observed.predicate = '(status = ANY (ARRAY[''pending''::text, ''retry''::text]))'
                WHEN 'idx_alarm_dispatch_deliveries_send_unit' THEN
                    observed.table_name = 'alarm_dispatch_deliveries'
                    AND observed.indnkeyatts = 1
                    AND observed.key_definitions = ARRAY['send_unit_id']::text[]
                    AND observed.predicate = '(send_unit_id IS NOT NULL)'
                WHEN 'idx_alarm_dispatch_deliveries_send_unit_due' THEN
                    observed.table_name = 'alarm_dispatch_deliveries'
                    AND observed.indnkeyatts = 3
                    AND observed.key_definitions = ARRAY['send_unit_id', 'next_attempt_at', 'id']::text[]
                    AND observed.predicate = '((send_unit_id IS NOT NULL) AND (status = ANY (ARRAY[''pending''::text, ''retry''::text])))'
                WHEN 'idx_yno_pending_due_created_id' THEN
                    observed.table_name = 'youtube_notification_outbox'
                    AND observed.indnkeyatts = 3
                    AND observed.key_definitions = ARRAY['next_attempt_at', 'created_at', 'id']::text[]
                    AND observed.predicate = '(status = ''PENDING''::text)'
                ELSE false
            END,
            false
        ) AS definition_ok
    FROM required
    LEFT JOIN observed ON observed.index_name = required.index_name
)
SELECT index_name, indisready, indisvalid, definition_ok
FROM checked
ORDER BY index_name;
