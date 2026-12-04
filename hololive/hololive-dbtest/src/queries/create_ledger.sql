CREATE SCHEMA hololive_dbtest_internal; CREATE TABLE hololive_dbtest_internal.schema_migrations (
			filename text PRIMARY KEY, checksum_sha256 text NOT NULL, applied_at timestamptz NOT NULL DEFAULT now())
