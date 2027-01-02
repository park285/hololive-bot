BEGIN;
SET LOCAL lock_timeout = '3s';
DO $ledger$
DECLARE
    later text;
BEGIN
    IF pg_catalog.to_regclass('public.schema_migrations') IS NULL
       OR pg_catalog.to_regclass('public.schema_migration_checksums') IS NULL THEN
        RAISE EXCEPTION 'both migration ledgers are required to revert 002';
    END IF;
    LOCK TABLE public.schema_migrations, public.schema_migration_checksums IN SHARE ROW EXCLUSIVE MODE;
    SELECT pg_catalog.max(filename) INTO later FROM (
        SELECT filename FROM public.schema_migrations
        UNION ALL
        SELECT filename FROM public.schema_migration_checksums
    ) AS receipts
    WHERE filename ~ '^[0-9]{3}_epoch5_' AND filename > '002_epoch5_collab_decisions.sql';
    IF later IS NOT NULL THEN
        RAISE EXCEPTION 'revert % first', later;
    END IF;
    IF NOT EXISTS (
        SELECT FROM public.schema_migrations m JOIN public.schema_migration_checksums c USING (filename)
        WHERE filename = '002_epoch5_collab_decisions.sql'
          AND c.checksum_sha256 = 'fa30f5ab5995ef95410c74ddfd076ebeac1ceb43b70d62794301b320fa7fbcef'
    ) OR EXISTS (
        SELECT FROM public.schema_migrations m FULL JOIN public.schema_migration_checksums c USING (filename)
        WHERE m.applied_at IS NULL OR c.recorded_at IS NULL
    ) THEN
        RAISE EXCEPTION 'missing, unpaired or invalid migration receipt for revert 002';
    END IF;
    LOCK TABLE public.schedule_poster_posts, public.youtube_schedule_items, public.youtube_collab_decisions IN ACCESS EXCLUSIVE MODE;

    IF EXISTS (SELECT FROM public.youtube_collab_decisions) OR EXISTS (SELECT FROM public.youtube_schedule_items WHERE description <> '')
       OR EXISTS (SELECT FROM public.schedule_poster_posts WHERE collab_withdrawn) THEN
        RAISE EXCEPTION 'schedule items still carry attendance evidence';
    END IF;
    DELETE FROM public.schema_migration_checksums WHERE filename = '002_epoch5_collab_decisions.sql';
    DELETE FROM public.schema_migrations WHERE filename = '002_epoch5_collab_decisions.sql';
END
$ledger$;
DROP VIEW public.youtube_confirmed_collabs;
DROP VIEW public.youtube_collab_inputs;
DROP TABLE public.youtube_collab_decisions;
DROP INDEX public.youtube_schedule_collab_video;
ALTER TABLE public.youtube_schedule_items DROP COLUMN description;
ALTER TABLE public.schedule_poster_posts DROP COLUMN collab_withdrawn;
COMMIT;
