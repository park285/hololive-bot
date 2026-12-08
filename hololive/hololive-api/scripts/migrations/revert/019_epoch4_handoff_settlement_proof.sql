BEGIN;
SET LOCAL lock_timeout = '3s';

DO $ledger$
DECLARE
    later text;
BEGIN
    IF pg_catalog.to_regclass('public.schema_migrations') IS NULL THEN
        RETURN;
    END IF;
    SELECT pg_catalog.max(filename) INTO later
    FROM public.schema_migrations
    WHERE filename ~ '^[0-9]{3}_epoch4_' AND filename > '019_epoch4_handoff_settlement_proof.sql';
    IF later IS NOT NULL THEN
        RAISE EXCEPTION 'revert % first', later;
    END IF;
    DELETE FROM public.schema_migration_checksums WHERE filename = '019_epoch4_handoff_settlement_proof.sql';
    DELETE FROM public.schema_migrations WHERE filename = '019_epoch4_handoff_settlement_proof.sql';
END
$ledger$;

ALTER TABLE public.youtube_notification_send_request
    DROP CONSTRAINT IF EXISTS chk_youtube_send_request_handoff_settled,
    DROP COLUMN IF EXISTS handoff_settled_action,
    DROP COLUMN IF EXISTS handoff_settled_claim_xid;

COMMIT;
