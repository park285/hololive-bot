BEGIN;
SET LOCAL lock_timeout = '3s';

CREATE TABLE public.x_timeline_targets (
    x_user_id text PRIMARY KEY CHECK (x_user_id ~ '^[0-9]{1,20}$'),
    wanted_from timestamptz NOT NULL,
    wanted_until timestamptz NOT NULL,
    due_at timestamptz NOT NULL DEFAULT now(),
    collected_at timestamptz,
    covered_from timestamptz,
    newest_entry_id text CHECK (newest_entry_id ~ '^[0-9]{1,20}$'),
    failures integer NOT NULL DEFAULT 0 CHECK (failures >= 0),
    last_error text NOT NULL DEFAULT '' CHECK (last_error ~ '^[a-z0-9_]{0,64}$'),
    CONSTRAINT chk_x_timeline_window CHECK (wanted_from <= wanted_until),
    CONSTRAINT chk_x_timeline_coverage CHECK (
        (collected_at IS NULL) = (covered_from IS NULL) AND (covered_from IS NULL OR covered_from <= collected_at)
    )
);

CREATE TABLE public.x_timeline_posts (
    post_id text PRIMARY KEY CHECK (post_id ~ '^[0-9]{1,20}$'),
    x_user_id text NOT NULL CHECK (x_user_id ~ '^[0-9]{1,20}$'),
    posted_at timestamptz NOT NULL,
    schema_version smallint NOT NULL CHECK (schema_version = 1),
    payload jsonb NOT NULL,
    collected_at timestamptz NOT NULL,
    CONSTRAINT chk_x_timeline_post_payload CHECK (
        jsonb_typeof(payload) = 'object' AND octet_length(payload::text) <= 262144
        AND payload->>'id' IS NOT DISTINCT FROM post_id AND payload->'author'->>'id' IS NOT DISTINCT FROM x_user_id
    )
);
CREATE INDEX x_timeline_posts_recent ON public.x_timeline_posts (x_user_id, posted_at DESC);

CREATE FUNCTION public.x_timeline_claim(p_limit integer, p_lease_ms integer)
    RETURNS TABLE(x_user_id text, wanted_from timestamptz, covered_from timestamptz, newest_entry_id text,
        claimed_at timestamptz)
    LANGUAGE plpgsql SECURITY DEFINER
    SET search_path TO 'pg_catalog'
    AS $$
DECLARE
    now_at timestamptz := pg_catalog.statement_timestamp();
BEGIN
    IF session_user NOT IN ('hololive_collector_a', 'hololive_collector_b', 'hololive_collector_c', 'hololive_collector_d') THEN
        RAISE EXCEPTION 'X timeline collection is reserved for collector logins' USING ERRCODE = '42501';
    END IF;
    IF p_limit IS NULL OR p_limit NOT BETWEEN 0 AND 100
       OR p_lease_ms IS NULL OR p_lease_ms NOT BETWEEN 1000 AND 3600000 THEN
        RAISE EXCEPTION 'X timeline claim is invalid' USING ERRCODE = '22023';
    END IF;
    RETURN QUERY
    WITH due AS MATERIALIZED (
        SELECT c.x_user_id AS due_user_id FROM public.x_timeline_targets c
        WHERE c.wanted_until > now_at AND c.due_at <= now_at
        ORDER BY c.due_at, c.x_user_id
        LIMIT p_limit
        FOR UPDATE SKIP LOCKED
    )
    UPDATE public.x_timeline_targets t
    SET due_at = now_at + p_lease_ms * interval '1 millisecond'
    FROM due
    WHERE t.x_user_id = due.due_user_id
    RETURNING t.x_user_id, t.wanted_from, t.covered_from, t.newest_entry_id, now_at;
END
$$;

CREATE FUNCTION public.x_timeline_publish(p_x_user_id text, p_started_at timestamptz, p_covered_from timestamptz,
        p_newest_entry_id text, p_due_in_ms integer, p_posts jsonb) RETURNS integer
    LANGUAGE plpgsql SECURITY DEFINER
    SET search_path TO 'pg_catalog'
    AS $$
DECLARE
    now_at timestamptz := pg_catalog.statement_timestamp();
    stored integer;
BEGIN
    IF session_user NOT IN ('hololive_collector_a', 'hololive_collector_b', 'hololive_collector_c', 'hololive_collector_d') THEN
        RAISE EXCEPTION 'X timeline collection is reserved for collector logins' USING ERRCODE = '42501';
    END IF;
    IF p_started_at IS NULL OR p_covered_from IS NULL OR p_covered_from > p_started_at
       OR p_started_at > now_at + interval '2 seconds'
       OR p_due_in_ms IS NULL OR p_due_in_ms NOT BETWEEN 1000 AND 3600000
       OR pg_catalog.jsonb_typeof(p_posts) IS DISTINCT FROM 'array' OR pg_catalog.jsonb_array_length(p_posts) > 2000 THEN
        RAISE EXCEPTION 'X timeline publication is invalid' USING ERRCODE = '22023';
    END IF;
    PERFORM 1 FROM public.x_timeline_targets t WHERE t.x_user_id = p_x_user_id FOR UPDATE;
    IF NOT FOUND THEN
        RAISE EXCEPTION 'X timeline target does not exist' USING ERRCODE = '22023';
    END IF;
    INSERT INTO public.x_timeline_posts AS p (post_id, x_user_id, posted_at, schema_version, payload, collected_at)
    SELECT item->>'id', p_x_user_id, (item->>'posted_at')::timestamptz, 1, item, p_started_at
    FROM pg_catalog.jsonb_array_elements(p_posts) AS item
    WHERE ((item->>'posted_at')::timestamptz < now_at - interval '30 days') IS NOT TRUE
    ON CONFLICT (post_id) DO UPDATE SET payload = EXCLUDED.payload, collected_at = EXCLUDED.collected_at
    WHERE p.payload IS DISTINCT FROM EXCLUDED.payload;
    GET DIAGNOSTICS stored = ROW_COUNT;
    DELETE FROM public.x_timeline_posts p WHERE p.posted_at < now_at - interval '30 days';
    UPDATE public.x_timeline_targets t
    SET collected_at = p_started_at,
        covered_from = GREATEST(p_covered_from, LEAST(p_started_at, now_at - interval '30 days')),
        newest_entry_id = coalesce(p_newest_entry_id, t.newest_entry_id),
        due_at = now_at + p_due_in_ms * interval '1 millisecond', failures = 0, last_error = ''
    WHERE t.x_user_id = p_x_user_id;
    RETURN stored;
END
$$;

CREATE FUNCTION public.x_timeline_fail(p_x_user_id text, p_error text, p_due_in_ms integer) RETURNS boolean
    LANGUAGE plpgsql SECURITY DEFINER
    SET search_path TO 'pg_catalog'
    AS $$
BEGIN
    IF session_user NOT IN ('hololive_collector_a', 'hololive_collector_b', 'hololive_collector_c', 'hololive_collector_d') THEN
        RAISE EXCEPTION 'X timeline collection is reserved for collector logins' USING ERRCODE = '42501';
    END IF;
    IF p_error IS NULL OR p_error !~ '^[a-z0-9_]{1,64}$'
       OR p_due_in_ms IS NULL OR p_due_in_ms NOT BETWEEN 1000 AND 3600000 THEN
        RAISE EXCEPTION 'X timeline failure report is invalid' USING ERRCODE = '22023';
    END IF;
    UPDATE public.x_timeline_targets t
    SET failures = t.failures + 1, last_error = p_error,
        due_at = pg_catalog.statement_timestamp() + p_due_in_ms * interval '1 millisecond'
    WHERE t.x_user_id = p_x_user_id;
    RETURN FOUND;
END
$$;

REVOKE ALL ON public.x_timeline_targets, public.x_timeline_posts FROM PUBLIC;
REVOKE ALL ON FUNCTION public.x_timeline_claim(integer,integer), public.x_timeline_publish(text,timestamptz,timestamptz,text,integer,jsonb), public.x_timeline_fail(text,text,integer) FROM PUBLIC;
DO $acl$
DECLARE
    item record;
BEGIN
    FOR item IN
        SELECT DISTINCT pg_catalog.format('TABLE %s', c.oid::pg_catalog.regclass) AS target, r.rolname AS grantee
        FROM pg_catalog.pg_class c
        CROSS JOIN LATERAL pg_catalog.aclexplode(c.relacl) a
        JOIN pg_catalog.pg_roles r ON r.oid = a.grantee
        WHERE c.oid IN ('public.x_timeline_targets'::pg_catalog.regclass, 'public.x_timeline_posts'::pg_catalog.regclass)
          AND a.grantee <> c.relowner
        UNION
        SELECT DISTINCT pg_catalog.format('FUNCTION %s', p.oid::pg_catalog.regprocedure), r.rolname
        FROM pg_catalog.pg_proc p
        CROSS JOIN LATERAL pg_catalog.aclexplode(p.proacl) a
        JOIN pg_catalog.pg_roles r ON r.oid = a.grantee
        WHERE p.pronamespace = 'public'::pg_catalog.regnamespace
          AND p.proname IN ('x_timeline_claim', 'x_timeline_publish', 'x_timeline_fail') AND a.grantee <> p.proowner
    LOOP
        EXECUTE pg_catalog.format('REVOKE ALL ON %s FROM %I', item.target, item.grantee);
    END LOOP;
    IF EXISTS (SELECT FROM pg_catalog.pg_roles WHERE rolname = 'hololive_runtime') THEN
        GRANT SELECT, INSERT, UPDATE ON public.x_timeline_targets TO hololive_runtime;
        GRANT SELECT ON public.x_timeline_posts TO hololive_runtime;
    END IF;
    FOR item IN
        SELECT r.rolname AS grantee FROM pg_catalog.pg_roles r
        WHERE r.rolname IN ('hololive_collector_a', 'hololive_collector_b', 'hololive_collector_c', 'hololive_collector_d')
    LOOP
        EXECUTE pg_catalog.format('GRANT EXECUTE ON FUNCTION public.x_timeline_claim(integer,integer), public.x_timeline_publish(text,timestamptz,timestamptz,text,integer,jsonb), public.x_timeline_fail(text,text,integer) TO %I', item.grantee);
    END LOOP;
END
$acl$;
COMMIT;
