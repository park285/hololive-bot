    CROSS JOIN LATERAL (
        SELECT
            statements.query ~* 'WITH[[:space:]]+clock[[:space:]]+AS[[:space:]]+MATERIALIZED[[:space:]]*[(]'
            AND statements.query ~* '[)][[:space:]]*,[[:space:]]*due_window[[:space:]]+AS[[:space:]]+MATERIALIZED[[:space:]]*[(]'
            AND statements.query ~* '[)][[:space:]]*,[[:space:]]*unit_candidates[[:space:]]+AS[[:space:]]*[(]'
            AND statements.query ~* '[)][[:space:]]*,[[:space:]]*locked_units[[:space:]]+AS[[:space:]]*[(]'
            AND statements.query ~* '[)][[:space:]]*,[[:space:]]*ranked_units[[:space:]]+AS[[:space:]]*[(]'
            AND statements.query ~* '[)][[:space:]]*,[[:space:]]*next_units[[:space:]]+AS[[:space:]]*[(]'
            AND statements.query ~* '[)][[:space:]]*,[[:space:]]*locked_deliveries[[:space:]]+AS[[:space:]]+MATERIALIZED[[:space:]]*[(]'
            AND statements.query ~* '[)][[:space:]]*,[[:space:]]*eligible_units[[:space:]]+AS[[:space:]]+MATERIALIZED[[:space:]]*[(]'
            AND statements.query ~* '[)][[:space:]]*,[[:space:]]*updated[[:space:]]+AS[[:space:]]*[(]'
            AND statements.query ~* 'UPDATE[[:space:]]+alarm_dispatch_deliveries[[:space:]]+d[[:space:]]+SET'
            AND statements.query ~* 'lock_expires_at[[:space:]]*=[[:space:]]*clock[.]now[[:space:]]*[+]'
            AND statements.query ~* 'RETURNING[[:space:]]+d[.]id[[:space:]]*,[[:space:]]*d[.]event_id'
            AND statements.query ~* 'd[.]claim_keys'
            AND statements.query ~* 'd[.]delivery_context'
            AND statements.query ~* 'FROM[[:space:]]+updated'
            AND statements.query ~* 'FOR[[:space:]]+UPDATE[[:space:]]+OF[[:space:]]+u[[:space:]]+SKIP[[:space:]]+LOCKED' AS is_alarm,
            statements.query ~* 'WITH[[:space:]]+clock[[:space:]]+AS[[:space:]]+MATERIALIZED[[:space:]]*[(]'
            AND statements.query ~* '[)][[:space:]]*,[[:space:]]*claim[[:space:]]+AS[[:space:]]*[(]'
            AND statements.query ~* '[)][[:space:]]*,[[:space:]]*updated[[:space:]]+AS[[:space:]]*[(]'
            AND statements.query ~* 'UPDATE[[:space:]]+youtube_notification_outbox[[:space:]]+AS[[:space:]]+outbox[[:space:]]+SET[[:space:]]+locked_at'
            AND statements.query ~* 'FROM[[:space:]]+claim[[:space:]]+WHERE[[:space:]]+outbox[.]id[[:space:]]*=[[:space:]]*claim[.]id'
            AND statements.query ~* 'RETURNING[[:space:]]+outbox[.]id[[:space:]]*,[[:space:]]*outbox[.]kind[[:space:]]*,[[:space:]]*outbox[.]channel_id[[:space:]]*,[[:space:]]*outbox[.]content_id'
            AND statements.query ~* 'outbox[.]payload::text[[:space:]]+AS[[:space:]]+payload'
            AND statements.query ~* 'FROM[[:space:]]+updated'
            AND statements.query ~* 'FOR[[:space:]]+UPDATE[[:space:]]+OF[[:space:]]+outbox[[:space:]]+SKIP[[:space:]]+LOCKED' AS is_youtube,
            statements.query ~* 'UPDATE[[:space:]]+alarm_dispatch_deliveries[[:space:]]'
            AND statements.query ~* 'SKIP[[:space:]]+LOCKED' AS alarm_shaped,
            statements.query ~* 'UPDATE[[:space:]]+youtube_notification_outbox[[:space:]]'
            AND statements.query ~* 'SKIP[[:space:]]+LOCKED' AS youtube_shaped
    ) AS fingerprint
