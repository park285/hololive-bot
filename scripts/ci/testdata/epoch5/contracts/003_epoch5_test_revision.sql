SELECT 'fixture.revision', pg_catalog.has_column_privilege('hololive_runtime', 'public.fixture_memo', 'revision', 'UPDATE')
   AND EXISTS (SELECT FROM pg_catalog.pg_constraint WHERE conrelid='public.fixture_memo'::regclass AND conname='fixture_reviewed' AND convalidated);
