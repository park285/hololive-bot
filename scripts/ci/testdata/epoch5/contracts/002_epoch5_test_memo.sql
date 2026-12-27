SELECT 'fixture.memo', pg_catalog.to_regclass('public.fixture_memo') IS NOT NULL
   AND pg_catalog.has_column_privilege('hololive_runtime', 'public.fixture_memo', 'body', 'UPDATE');
