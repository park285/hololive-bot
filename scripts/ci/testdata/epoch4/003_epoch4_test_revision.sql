BEGIN;
DO $settings$
BEGIN
    IF current_setting('check_function_bodies') <> 'on' OR current_setting('search_path') <> 'pg_catalog, public, pg_temp' THEN
        RAISE EXCEPTION 'migration settings leaked';
    END IF;
END
$settings$;
DO $immediate$
BEGIN
    BEGIN
        INSERT INTO public.fixture_immediate_child VALUES (2);
        RAISE EXCEPTION 'initially immediate check leaked its previous deferred mode';
    EXCEPTION WHEN foreign_key_violation THEN NULL;
    END;
END
$immediate$;
CREATE TABLE public.fixture_later_child(k integer CONSTRAINT fixture_later_fk REFERENCES public.fixture_parent(k) DEFERRABLE INITIALLY DEFERRED);
INSERT INTO public.fixture_later_child VALUES (2);
INSERT INTO public.fixture_child VALUES (2);
INSERT INTO public.fixture_parent VALUES (2);
ALTER TABLE public.fixture_memo ADD COLUMN revision integer NOT NULL DEFAULT 0;
UPDATE public.fixture_memo SET revision=revision+1;
ALTER TABLE public.fixture_memo ADD CONSTRAINT fixture_reviewed CHECK (body <> 'reject');
COMMIT;
