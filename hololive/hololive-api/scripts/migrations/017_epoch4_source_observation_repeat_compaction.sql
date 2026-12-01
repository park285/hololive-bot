BEGIN;
SET LOCAL lock_timeout = '3s';

CREATE TABLE public.source_observation_repeat_heads (
    provider_id smallint NOT NULL,
    observation_kind_id smallint NOT NULL,
    subject_key text NOT NULL,
    scope_sha256 bytea NOT NULL,
    observation_id bigint NOT NULL UNIQUE REFERENCES public.source_observations (id) ON DELETE CASCADE,
    payload_id bigint NOT NULL,
    schedule_observed_at jsonb,
    completeness_id smallint NOT NULL,
    continuity_id smallint NOT NULL,
    source_event_at timestamp with time zone,
    contract_generation bigint NOT NULL,
    decision_sha256 bytea NOT NULL,
    PRIMARY KEY (provider_id, observation_kind_id, subject_key, scope_sha256)
);

CREATE TABLE public.source_observation_repeats (
    observation_id bigint PRIMARY KEY REFERENCES public.source_observations (id) ON DELETE CASCADE
);

CREATE TABLE public.source_observation_repeat_retention_state (
    singleton boolean PRIMARY KEY DEFAULT true CHECK (singleton),
    cursor_id bigint NOT NULL DEFAULT 0 CHECK (cursor_id >= 0)
);

INSERT INTO public.source_observation_repeat_retention_state DEFAULT VALUES;

CREATE FUNCTION public.delete_source_observation_repeat_window(requested_cutoff timestamp with time zone, requested_limit integer, OUT deleted_count integer, OUT passed integer, OUT traversal_completed boolean)
 RETURNS record
 LANGUAGE plpgsql
 SECURITY DEFINER
 SET search_path TO 'pg_catalog'
 SET jit TO 'off'
AS $function$
DECLARE
    scan_limit CONSTANT integer := 1000;
    previous_id bigint;
    scanned_ids bigint[];
    candidate_ids bigint[];
    locked_ids bigint[];
    reached_cutoff boolean;
    scanned integer;
    locked integer;
BEGIN
    deleted_count := 0;
    passed := 0;
    traversal_completed := false;

    IF requested_cutoff IS NULL OR requested_limit IS NULL OR requested_limit NOT BETWEEN 1 AND 1000 THEN
        RETURN;
    END IF;

    PERFORM public.lock_youtube_live_runtime_state();
    SELECT state.cursor_id INTO STRICT previous_id
    FROM public.source_observation_repeat_retention_state state WHERE singleton FOR UPDATE;

    SELECT array_agg(scan.observation_id ORDER BY scan.observation_id),
           array_agg(scan.observation_id ORDER BY scan.observation_id) FILTER (WHERE scan.received_at < requested_cutoff),
           coalesce(bool_or(scan.received_at >= requested_cutoff), false)
    INTO scanned_ids, candidate_ids, reached_cutoff
    FROM (
        SELECT repeat.observation_id, observation.received_at
        FROM public.source_observation_repeats repeat
        JOIN public.source_observations observation ON observation.id = repeat.observation_id
        WHERE repeat.observation_id > previous_id
        ORDER BY repeat.observation_id LIMIT scan_limit
    ) scan;
    scanned := coalesce(cardinality(scanned_ids), 0);

    WITH protected AS MATERIALIZED (
        SELECT id FROM public.source_observation_retention_protected_ids(candidate_ids)
    )
    SELECT array_agg(candidate.id ORDER BY candidate.id) INTO locked_ids
    FROM (
        SELECT observation.id FROM public.source_observations observation
        WHERE observation.id = ANY(candidate_ids)
          AND NOT EXISTS (SELECT 1 FROM protected WHERE protected.id = observation.id)
          AND NOT EXISTS (SELECT 1 FROM public.source_observation_repeat_heads head
                          WHERE head.observation_id = observation.id)
          AND NOT EXISTS (SELECT 1 FROM public.source_observation_subject_heads head
                          WHERE head.source_observation_id = observation.id)
        ORDER BY observation.id
        LIMIT requested_limit FOR UPDATE OF observation SKIP LOCKED
    ) candidate;
    locked := coalesce(cardinality(locked_ids), 0);

    WITH protected AS MATERIALIZED (
        SELECT id FROM public.source_observation_retention_protected_ids(locked_ids)
    ), removed AS (
        DELETE FROM public.source_observations observation
        WHERE observation.id = ANY(locked_ids)
          AND NOT EXISTS (SELECT 1 FROM protected WHERE protected.id = observation.id)
        RETURNING observation.id
    )
    SELECT count(*) INTO deleted_count FROM removed;

    IF locked = requested_limit THEN
        previous_id := locked_ids[locked];
        passed := array_position(scanned_ids, previous_id);
    ELSE
        previous_id := scanned_ids[scanned];
        passed := scanned;
    END IF;
    IF scanned = 0 OR (locked < requested_limit AND (scanned < scan_limit OR reached_cutoff)) THEN
        previous_id := 0;
        traversal_completed := true;
    END IF;
    UPDATE public.source_observation_repeat_retention_state state
    SET cursor_id = previous_id
    WHERE singleton;
END
$function$;

REVOKE ALL ON TABLE public.source_observation_repeat_heads FROM PUBLIC;
REVOKE ALL ON TABLE public.source_observation_repeats FROM PUBLIC;
REVOKE ALL ON TABLE public.source_observation_repeat_retention_state FROM PUBLIC;
REVOKE ALL ON FUNCTION public.delete_source_observation_repeat_window(timestamp with time zone, integer) FROM PUBLIC;

DO $acl$
DECLARE
    item record;
BEGIN
    FOR item IN
        SELECT DISTINCT c.oid::regclass AS relation, r.rolname
        FROM pg_catalog.pg_class c
        CROSS JOIN LATERAL pg_catalog.aclexplode(c.relacl) a
        JOIN pg_catalog.pg_roles r ON r.oid = a.grantee
        WHERE c.oid IN ('public.source_observation_repeat_heads'::regclass, 'public.source_observation_repeats'::regclass,
                        'public.source_observation_repeat_retention_state'::regclass)
          AND a.grantee <> c.relowner
    LOOP
        EXECUTE format('REVOKE ALL ON TABLE %s FROM %I', item.relation, item.rolname);
    END LOOP;
    FOR item IN
        SELECT DISTINCT r.rolname
        FROM pg_catalog.pg_proc p
        CROSS JOIN LATERAL pg_catalog.aclexplode(p.proacl) a
        JOIN pg_catalog.pg_roles r ON r.oid = a.grantee
        WHERE p.oid = 'public.delete_source_observation_repeat_window(timestamp with time zone, integer)'::regprocedure
          AND a.grantee <> p.proowner
    LOOP
        EXECUTE format('REVOKE ALL ON FUNCTION public.delete_source_observation_repeat_window(timestamp with time zone, integer) FROM %I', item.rolname);
    END LOOP;
    IF EXISTS (SELECT FROM pg_catalog.pg_roles WHERE rolname = 'hololive_runtime') THEN
        GRANT SELECT, INSERT, UPDATE ON TABLE public.source_observation_repeat_heads TO hololive_runtime;
        GRANT SELECT, INSERT ON TABLE public.source_observation_repeats TO hololive_runtime;
        GRANT EXECUTE ON FUNCTION public.delete_source_observation_repeat_window(timestamp with time zone, integer) TO hololive_runtime;
    END IF;
END
$acl$;

COMMIT;
