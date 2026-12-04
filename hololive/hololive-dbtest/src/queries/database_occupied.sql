SELECT EXISTS (SELECT FROM pg_depend WHERE refclassid='pg_namespace'::regclass
			AND refobjid='public'::regnamespace AND classid <> 'pg_default_acl'::regclass) OR EXISTS (
			SELECT FROM pg_namespace WHERE nspname NOT IN ('public','information_schema') AND nspname !~ '^pg_')
