BEGIN;
CREATE FUNCTION public.fixture_late_ledger_write() RETURNS trigger LANGUAGE plpgsql AS $fn$
BEGIN
    IF NEW.body = 'late_timestamp' THEN
        UPDATE public.schema_migrations SET applied_at = applied_at - interval '1 second' WHERE filename LIKE '001_%';
    ELSE
        UPDATE public.schema_migrations SET applied_at = applied_at WHERE filename = '003_epoch4_test_revision.sql';
    END IF;
    RETURN NULL;
END
$fn$;
CREATE CONSTRAINT TRIGGER fixture_late_ledger_write AFTER UPDATE ON public.fixture_memo
    DEFERRABLE INITIALLY DEFERRED FOR EACH ROW EXECUTE FUNCTION public.fixture_late_ledger_write();
DO $tamper$
BEGIN
    CASE (SELECT body FROM public.fixture_memo WHERE id)
      WHEN 'timestamp' THEN UPDATE public.schema_migrations SET applied_at = applied_at - interval '1 second' WHERE filename LIKE '001_%';
      WHEN 'checksum' THEN UPDATE public.schema_migration_checksums SET checksum_sha256 = repeat('0',64) WHERE filename LIKE '001_%';
      WHEN 'same_call' THEN UPDATE public.schema_migrations SET applied_at = applied_at WHERE filename = '003_epoch4_test_revision.sql';
      WHEN 'late_timestamp', 'late_same_call' THEN UPDATE public.fixture_memo SET revision=revision+1;
      WHEN 'shape' THEN ALTER TABLE public.schema_migrations ADD COLUMN extra integer;
      ELSE RAISE EXCEPTION 'unrecognized preservation fixture';
    END CASE;
END
$tamper$;
COMMIT;
