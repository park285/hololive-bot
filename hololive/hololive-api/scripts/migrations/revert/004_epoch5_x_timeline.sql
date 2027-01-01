BEGIN;
SET LOCAL lock_timeout = '3s';
DO $ledger$
DECLARE
    later text;
BEGIN
    IF pg_catalog.to_regclass('public.schema_migrations') IS NULL THEN
        RETURN;
    END IF;
    SELECT pg_catalog.max(filename) INTO later FROM public.schema_migrations
    WHERE filename ~ '^[0-9]{3}_epoch5_' AND filename > '004_epoch5_x_timeline.sql';
    IF later IS NOT NULL THEN
        RAISE EXCEPTION 'revert % first', later;
    END IF;
    DELETE FROM public.schema_migration_checksums WHERE filename = '004_epoch5_x_timeline.sql';
    DELETE FROM public.schema_migrations WHERE filename = '004_epoch5_x_timeline.sql';
END
$ledger$;
DROP FUNCTION public.x_timeline_fail(text,text,integer);
DROP FUNCTION public.x_timeline_publish(text,timestamptz,timestamptz,text,integer,jsonb);
DROP FUNCTION public.x_timeline_claim(integer,integer);
DROP TABLE public.x_timeline_posts;
DROP TABLE public.x_timeline_targets;
COMMIT;
