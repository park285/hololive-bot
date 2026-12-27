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
    WHERE filename ~ '^[0-9]{3}_epoch5_' AND filename > '002_epoch5_collab_decisions.sql';
    IF later IS NOT NULL THEN
        RAISE EXCEPTION 'revert % first', later;
    END IF;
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
