BEGIN;
SET LOCAL check_function_bodies = false;

CREATE TYPE public.alarm_type AS ENUM (
    'LIVE',
    'COMMUNITY',
    'SHORTS',
    'BIRTHDAY',
    'ANNIVERSARY',
    'EVENT_GRADE'
);

CREATE FUNCTION public.alarm_dispatch_closeout_snapshot(p_delivery_id bigint) RETURNS TABLE(send_unit_id bigint, target_ids bigint[], target_revisions jsonb, status_metadata jsonb, original_sha256 text, member_count bigint)
    LANGUAGE sql STABLE
    AS $_$
    WITH target AS (
        SELECT d.send_unit_id FROM public.alarm_dispatch_deliveries d WHERE d.id = p_delivery_id
    ), members AS (
        SELECT d.id, d.updated_at, d.status, d.attempt_count, d.last_error_code,
               d.quarantined_at, d.sent_at, d.cancelled_at,
               to_jsonb(d) AS delivery_facts, to_jsonb(e) AS event_facts,
               to_jsonb(u) AS unit_facts
        FROM public.alarm_dispatch_deliveries d
        JOIN target t ON d.send_unit_id = t.send_unit_id
        JOIN public.alarm_dispatch_events e ON e.id = d.event_id
        JOIN public.alarm_dispatch_send_units u ON u.id = d.send_unit_id
        ORDER BY d.id LIMIT 101
    ), aggregate AS (
        SELECT count(id) AS member_count,
               array_agg(id ORDER BY id) AS target_ids,
               jsonb_agg(jsonb_build_object('id', id::text, 'updatedAt', updated_at) ORDER BY id) AS target_revisions,
               jsonb_agg(jsonb_build_object(
                   'id', id::text, 'status', status, 'attemptCount', attempt_count,
                   'lastErrorCode', CASE
                       WHEN last_error_code ~ '^[A-Za-z0-9_.:-]{1,128}$' THEN last_error_code
                       WHEN last_error_code = '' THEN '' ELSE 'unclassified' END,
                   'updatedAt', updated_at,
                   'quarantinedAt', quarantined_at, 'sentAt', sent_at, 'cancelledAt', cancelled_at
               ) ORDER BY id) AS status_metadata,
               jsonb_agg(jsonb_build_object(
                   'delivery', delivery_facts,
                   'event', event_facts, 'sendUnit', unit_facts
               ) ORDER BY id) AS original_facts
        FROM members m
    )
    SELECT (SELECT t.send_unit_id FROM target t), a.target_ids, a.target_revisions,
           a.status_metadata, encode(sha256(convert_to(a.original_facts::text, 'UTF8')), 'hex'),
           a.member_count
    FROM aggregate a
    WHERE a.member_count > 0
$_$;

CREATE FUNCTION public.assert_source_observation_payload_count(actual bigint, expected bigint) RETURNS bigint
    LANGUAGE plpgsql IMMUTABLE SECURITY DEFINER
    SET search_path TO 'pg_catalog'
    AS $$
BEGIN
    IF actual <> expected THEN
        RAISE EXCEPTION 'source observation payload resolution incomplete: % of %', actual, expected;
    END IF;
    RETURN actual;
END
$$;

CREATE FUNCTION public.assert_source_observation_payload_match(requested_id bigint, stored_payload jsonb, expected_payload jsonb) RETURNS bigint
    LANGUAGE plpgsql IMMUTABLE SECURITY DEFINER
    SET search_path TO 'pg_catalog'
    AS $$
BEGIN
    IF stored_payload IS DISTINCT FROM expected_payload THEN
        RAISE EXCEPTION 'source observation payload digest collision or content mismatch';
    END IF;
    RETURN requested_id;
END
$$;

CREATE FUNCTION public.collector_session_instance() RETURNS text
    LANGUAGE plpgsql STABLE
    SET search_path TO 'pg_catalog'
    AS $$
BEGIN
    CASE session_user
        WHEN 'hololive_collector_a' THEN RETURN 'collector-a';
        WHEN 'hololive_collector_b' THEN RETURN 'collector-b';
        WHEN 'hololive_collector_c' THEN RETURN 'collector-c';
        WHEN 'hololive_collector_d' THEN RETURN 'collector-d';
        ELSE NULL;
    END CASE;

    IF session_user = 'hololive_scraper' THEN
        RAISE EXCEPTION 'collector database identity is not bound to a collector instance'
            USING ERRCODE = '42501';
    END IF;

    IF EXISTS (SELECT 1 FROM pg_catalog.pg_roles WHERE rolname = 'hololive_scraper') THEN
        IF pg_catalog.pg_has_role(session_user, 'hololive_scraper', 'MEMBER')
           AND NOT EXISTS (SELECT 1 FROM pg_catalog.pg_roles WHERE rolname = session_user AND rolsuper) THEN
            RAISE EXCEPTION 'collector database identity is not bound to a collector instance'
                USING ERRCODE = '42501';
        END IF;
    END IF;

    RETURN NULL;
END
$$;

CREATE FUNCTION public.delete_retired_youtube_collection_job_leases(requested_cutoff timestamp with time zone, requested_limit integer) RETURNS TABLE(deleted_job_key text)
    LANGUAGE sql SECURITY DEFINER
    SET search_path TO 'pg_catalog'
    AS $$
    WITH candidate AS (
        SELECT lease.job_key
        FROM public.youtube_collection_job_leases AS lease
        JOIN public.youtube_collection_projection_generations AS generation
          ON generation.generation = lease.projection_generation
        WHERE generation.status = 'RETIRED'
          AND generation.valid_until < requested_cutoff
          AND (
              lease.slot_state <> 'ACTIVE'
              OR lease.lease_expires_at < clock_timestamp()
          )
        ORDER BY generation.generation, lease.job_key
        LIMIT CASE
            WHEN requested_limit BETWEEN 1 AND 1000 THEN requested_limit
            ELSE 0
        END
        FOR UPDATE OF lease SKIP LOCKED
    )
    DELETE FROM public.youtube_collection_job_leases AS lease
    USING candidate
    WHERE lease.job_key = candidate.job_key
    RETURNING lease.job_key
$$;

CREATE FUNCTION public.delete_retired_youtube_projection_batch(requested_cutoff timestamp with time zone, requested_limit integer) RETURNS TABLE(deleted_reasons bigint, deleted_targets bigint, deleted_generations bigint)
    LANGUAGE plpgsql SECURITY DEFINER
    SET search_path TO 'pg_catalog'
    AS $$
DECLARE
    chosen_generation BIGINT;
    locked_target_ctids TID[];
BEGIN
    deleted_reasons := 0;
    deleted_targets := 0;
    deleted_generations := 0;
    IF requested_cutoff IS NULL OR requested_limit IS NULL OR requested_limit NOT BETWEEN 1 AND 1000 THEN
        RAISE EXCEPTION 'invalid projection retention request' USING ERRCODE = '22023';
    END IF;

    PERFORM public.lock_youtube_collection_runtime_bundles();

    SELECT generation.generation INTO chosen_generation
    FROM public.youtube_collection_projection_generations AS generation
    WHERE generation.status = 'RETIRED'
      AND generation.valid_until < requested_cutoff
      AND NOT EXISTS (
          SELECT 1 FROM public.youtube_collection_job_leases AS lease
          WHERE lease.projection_generation = generation.generation
      )
    ORDER BY generation.valid_until, generation.generation
    LIMIT 1
    FOR UPDATE OF generation SKIP LOCKED;

    IF chosen_generation IS NULL OR EXISTS (
        SELECT 1 FROM public.youtube_collection_job_leases AS lease
        WHERE lease.projection_generation = chosen_generation
    ) THEN
        RETURN NEXT;
        RETURN;
    END IF;

    WITH candidates AS (
        SELECT reason.projection_generation, reason.subject_key,
               reason.observation_kind, reason.reason_kind, reason.reason_key
        FROM public.youtube_collection_target_reasons AS reason
        WHERE reason.projection_generation = chosen_generation
        ORDER BY reason.subject_key, reason.observation_kind,
                 reason.reason_kind, reason.reason_key
        LIMIT requested_limit
        FOR UPDATE OF reason SKIP LOCKED
    )
    DELETE FROM public.youtube_collection_target_reasons AS reason
    USING candidates AS candidate
    WHERE (reason.projection_generation, reason.subject_key, reason.observation_kind,
           reason.reason_kind, reason.reason_key) =
          (candidate.projection_generation, candidate.subject_key, candidate.observation_kind,
           candidate.reason_kind, candidate.reason_key);
    GET DIAGNOSTICS deleted_reasons = ROW_COUNT;

    IF deleted_reasons < requested_limit THEN
        SELECT pg_catalog.array_agg(candidate.ctid) INTO locked_target_ctids
        FROM (
            SELECT target.ctid
            FROM public.youtube_collection_targets AS target
            WHERE target.projection_generation = chosen_generation
              AND NOT EXISTS (
                  SELECT 1 FROM public.youtube_collection_target_reasons AS reason
                  WHERE (reason.projection_generation, reason.subject_key, reason.observation_kind) =
                        (target.projection_generation, target.subject_key, target.observation_kind)
              )
            ORDER BY target.subject_key, target.observation_kind
            LIMIT requested_limit - deleted_reasons
            FOR UPDATE OF target SKIP LOCKED
        ) AS candidate;

        DELETE FROM public.youtube_collection_targets AS target
        WHERE target.projection_generation = chosen_generation
          AND target.ctid = ANY(locked_target_ctids)
          AND NOT EXISTS (
              SELECT 1 FROM public.youtube_collection_target_reasons AS reason
              WHERE (reason.projection_generation, reason.subject_key, reason.observation_kind) =
                    (target.projection_generation, target.subject_key, target.observation_kind)
          );
        GET DIAGNOSTICS deleted_targets = ROW_COUNT;
    END IF;

    DELETE FROM public.youtube_collection_projection_generations AS generation
    WHERE generation.generation = chosen_generation
      AND generation.status = 'RETIRED'
      AND generation.valid_until < requested_cutoff
      AND NOT EXISTS (SELECT 1 FROM public.youtube_collection_job_leases AS lease
                      WHERE lease.projection_generation = generation.generation)
      AND NOT EXISTS (SELECT 1 FROM public.youtube_collection_targets AS target
                      WHERE target.projection_generation = generation.generation);
    GET DIAGNOSTICS deleted_generations = ROW_COUNT;
    RETURN NEXT;
END
$$;

CREATE FUNCTION public.delete_source_collection_checkpoint_retention_batch(requested_cutoff timestamp with time zone, requested_limit integer) RETURNS TABLE(deleted_scope_sha256 text)
    LANGUAGE sql SECURITY DEFINER
    SET search_path TO 'pg_catalog'
    AS $$
    WITH candidates AS (
        SELECT checkpoint.provider,
               checkpoint.observation_kind,
               checkpoint.subject_key,
               checkpoint.scope_sha256
        FROM public.source_collection_checkpoints AS checkpoint
        WHERE checkpoint.updated_at < requested_cutoff
          AND EXISTS (
              SELECT 1
              FROM public.source_collection_checkpoints AS newer
              WHERE newer.provider = checkpoint.provider
                AND newer.observation_kind = checkpoint.observation_kind
                AND newer.subject_key = checkpoint.subject_key
                AND (newer.updated_at, newer.scope_sha256) >
                    (checkpoint.updated_at, checkpoint.scope_sha256)
          )
        ORDER BY checkpoint.updated_at,
                 checkpoint.provider,
                 checkpoint.observation_kind,
                 checkpoint.subject_key,
                 checkpoint.scope_sha256
        LIMIT CASE
            WHEN requested_limit BETWEEN 1 AND 1000 THEN requested_limit
            ELSE 0
        END
        FOR UPDATE OF checkpoint SKIP LOCKED
    )
    DELETE FROM public.source_collection_checkpoints AS checkpoint
    USING candidates AS candidate
    WHERE checkpoint.provider = candidate.provider
      AND checkpoint.observation_kind = candidate.observation_kind
      AND checkpoint.subject_key = candidate.subject_key
      AND checkpoint.scope_sha256 = candidate.scope_sha256
      AND checkpoint.updated_at < requested_cutoff
      AND EXISTS (
          SELECT 1
          FROM public.source_collection_checkpoints AS newer
          WHERE newer.provider = checkpoint.provider
            AND newer.observation_kind = checkpoint.observation_kind
            AND newer.subject_key = checkpoint.subject_key
            AND (newer.updated_at, newer.scope_sha256) >
                (checkpoint.updated_at, checkpoint.scope_sha256)
      )
    RETURNING checkpoint.scope_sha256
$$;

CREATE FUNCTION public.delete_source_observation_payload_batch(requested_cutoff timestamp with time zone, requested_limit integer) RETURNS bigint
    LANGUAGE plpgsql SECURITY DEFINER
    SET search_path TO 'pg_catalog'
    AS $$
DECLARE
    previous_id bigint;
    candidate_ids bigint[];
    deleted bigint;
BEGIN
    IF requested_cutoff IS NULL OR requested_limit IS NULL OR requested_limit NOT BETWEEN 1 AND 1000 THEN
        RAISE EXCEPTION 'invalid payload retention request' USING ERRCODE = '22023';
    END IF;
    SELECT cursor_id INTO previous_id FROM public.source_observation_payload_gc_state
    WHERE singleton FOR UPDATE;
    SELECT array_agg(candidate.id ORDER BY candidate.id) INTO candidate_ids
    FROM (
        SELECT payload.id FROM public.source_observation_payloads payload
        WHERE payload.id > previous_id AND payload.created_at < requested_cutoff
        ORDER BY payload.id LIMIT requested_limit FOR UPDATE SKIP LOCKED
    ) candidate;
    DELETE FROM public.source_observation_payloads payload
    WHERE payload.id = ANY(candidate_ids)
      AND NOT EXISTS (SELECT 1 FROM public.source_observations observation WHERE observation.payload_id = payload.id);
    GET DIAGNOSTICS deleted = ROW_COUNT;
    UPDATE public.source_observation_payload_gc_state
    SET cursor_id = coalesce(candidate_ids[array_length(candidate_ids, 1)], 0)
    WHERE singleton;
    RETURN deleted;
END
$$;

CREATE FUNCTION public.delete_source_observation_provenance_batch(requested_limit integer) RETURNS bigint
    LANGUAGE plpgsql SECURITY DEFINER
    SET search_path TO 'pg_catalog'
    AS $$
DECLARE
    previous_id integer;
    window_end integer;
    locked_ids integer[];
    deleted bigint;
BEGIN
    IF requested_limit IS NULL OR requested_limit NOT BETWEEN 1 AND 1000 THEN
        RAISE EXCEPTION 'invalid provenance retention request' USING ERRCODE = '22023';
    END IF;
    SELECT cursor_id INTO STRICT previous_id FROM public.source_observation_provenance_gc_state
    WHERE singleton FOR UPDATE;
    SELECT max(scan.id) INTO window_end
    FROM (
        SELECT provenance.id FROM public.source_observation_provenances AS provenance
        WHERE provenance.id > previous_id
        ORDER BY provenance.id LIMIT requested_limit
    ) AS scan;
    SELECT array_agg(candidate.id) INTO locked_ids
    FROM (
        SELECT provenance.id FROM public.source_observation_provenances AS provenance
        WHERE provenance.id > previous_id AND provenance.id <= window_end
          AND NOT EXISTS (
              SELECT 1 FROM public.source_observations AS observation
              WHERE observation.provenance_id = provenance.id
          )
        FOR UPDATE OF provenance SKIP LOCKED
    ) AS candidate;
    DELETE FROM public.source_observation_provenances AS provenance
    WHERE provenance.id = ANY(locked_ids)
      AND NOT EXISTS (
          SELECT 1 FROM public.source_observations AS observation
          WHERE observation.provenance_id = provenance.id
      );
    GET DIAGNOSTICS deleted = ROW_COUNT;
    UPDATE public.source_observation_provenance_gc_state
    SET cursor_id = coalesce(window_end, 0)
    WHERE singleton;
    RETURN deleted;
END
$$;

CREATE FUNCTION public.delete_source_observation_repeat_window(requested_cutoff timestamp with time zone, requested_limit integer, OUT deleted_count integer, OUT passed integer, OUT traversal_completed boolean) RETURNS record
    LANGUAGE plpgsql SECURITY DEFINER
    SET search_path TO 'pg_catalog'
    SET jit TO 'off'
    AS $$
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
$$;

CREATE FUNCTION public.delete_source_observation_retention_batch(requested_kinds text[], requested_cutoffs timestamp with time zone[], requested_limit integer) RETURNS TABLE(deleted_id bigint)
    LANGUAGE plpgsql SECURITY DEFINER
    SET search_path TO 'pg_catalog'
    SET jit TO 'off'
    AS $$
BEGIN
    RETURN QUERY SELECT unnest(retention_window.deleted_ids)
    FROM public.delete_source_observation_retention_window(requested_kinds, requested_cutoffs, requested_limit) retention_window;
END
$$;

CREATE FUNCTION public.delete_source_observation_retention_window(requested_kinds text[], requested_cutoffs timestamp with time zone[], requested_limit integer, OUT deleted_ids bigint[], OUT passed integer, OUT traversal_completed boolean) RETURNS record
    LANGUAGE plpgsql SECURITY DEFINER
    SET search_path TO 'pg_catalog'
    SET jit TO 'off'
    AS $$
DECLARE
    scan_limit CONSTANT integer := 1000;
    previous_at timestamptz;
    previous_id bigint;
    upper_at timestamptz;
    high_id bigint;
    candidate_ids bigint[];
    candidate_times timestamptz[];
    locked_ids bigint[];
    locked_times timestamptz[];
    scanned integer;
    locked integer;
BEGIN
    deleted_ids := '{}';
    passed := 0;
    traversal_completed := false;

    IF requested_limit IS NULL OR requested_limit NOT BETWEEN 1 AND 1000
       OR cardinality(requested_kinds) IS NULL OR cardinality(requested_kinds) NOT BETWEEN 1 AND 16
       OR cardinality(requested_cutoffs) IS DISTINCT FROM cardinality(requested_kinds) THEN
        RETURN;
    END IF;

    PERFORM public.lock_youtube_live_runtime_state();
    SELECT state.cursor_received_at, state.cursor_id, state.upper_received_at, state.upper_id
    INTO STRICT previous_at, previous_id, upper_at, high_id
    FROM public.source_observation_retention_state state WHERE singleton FOR UPDATE;

    IF upper_at IS NULL THEN
        SELECT edge.received_at, edge.id INTO upper_at, high_id
        FROM (
            SELECT kind.id AS kind_id, max(requested_cutoffs[p]) AS cutoff
            FROM generate_subscripts(requested_kinds, 1) p
            JOIN public.source_observation_kinds AS kind ON kind.name = requested_kinds[p]
            GROUP BY kind.id
        ) policy CROSS JOIN LATERAL (
            SELECT observation.received_at, observation.id
            FROM public.source_observations observation
            WHERE observation.observation_kind_id = policy.kind_id AND observation.received_at < policy.cutoff
            ORDER BY observation.received_at DESC, observation.id DESC LIMIT 1
        ) edge ORDER BY edge.received_at DESC, edge.id DESC LIMIT 1;
    END IF;

    WITH policies AS (
        SELECT kind.id AS kind_id, max(requested_cutoffs[p]) AS cutoff
        FROM generate_subscripts(requested_kinds, 1) p
        JOIN public.source_observation_kinds AS kind ON kind.name = requested_kinds[p]
        GROUP BY kind.id
    ), scan_window AS MATERIALIZED (
        SELECT candidate.id, candidate.received_at
        FROM policies policy CROSS JOIN LATERAL (
            SELECT observation.id, observation.received_at FROM public.source_observations observation
            WHERE observation.observation_kind_id = policy.kind_id AND observation.received_at < policy.cutoff
              AND (observation.received_at, observation.id) > (previous_at, previous_id)
              AND (observation.received_at, observation.id) <= (upper_at, high_id)
            ORDER BY observation.received_at, observation.id LIMIT scan_limit
        ) candidate ORDER BY candidate.received_at, candidate.id LIMIT scan_limit
    )
    SELECT array_agg(id ORDER BY received_at, id), array_agg(received_at ORDER BY received_at, id)
    INTO candidate_ids, candidate_times FROM scan_window;
    scanned := coalesce(cardinality(candidate_ids), 0);

    WITH protected AS MATERIALIZED (
        SELECT id FROM public.source_observation_retention_protected_ids(candidate_ids)
    )
    SELECT array_agg(candidate.id ORDER BY candidate.received_at, candidate.id),
           array_agg(candidate.received_at ORDER BY candidate.received_at, candidate.id)
    INTO locked_ids, locked_times
    FROM (
        SELECT observation.id, observation.received_at FROM public.source_observations observation
        WHERE observation.id = ANY(candidate_ids)
          AND NOT EXISTS (SELECT 1 FROM protected WHERE protected.id = observation.id)
        ORDER BY observation.received_at, observation.id
        LIMIT requested_limit FOR UPDATE OF observation SKIP LOCKED
    ) candidate;
    locked := coalesce(cardinality(locked_ids), 0);
    WITH protected AS MATERIALIZED (
        SELECT id FROM public.source_observation_retention_protected_ids(locked_ids)
    ), deleted AS (
        DELETE FROM public.source_observations observation
        WHERE observation.id = ANY(locked_ids)
          AND NOT EXISTS (SELECT 1 FROM protected WHERE protected.id = observation.id)
        RETURNING observation.id
    )
    SELECT coalesce(array_agg(deleted.id), '{}') INTO deleted_ids FROM deleted;

    IF locked = requested_limit THEN
        previous_at := locked_times[locked];
        previous_id := locked_ids[locked];
        passed := array_position(candidate_ids, previous_id);
    ELSE
        previous_at := candidate_times[scanned];
        previous_id := candidate_ids[scanned];
        passed := scanned;
    END IF;
    IF scanned = 0 OR (scanned < scan_limit AND locked < requested_limit)
       OR (previous_at, previous_id) >= (upper_at, high_id) THEN
        previous_at := '-infinity';
        previous_id := 0;
        upper_at := NULL;
        high_id := NULL;
        traversal_completed := true;
    END IF;
    UPDATE public.source_observation_retention_state state
    SET cursor_received_at = previous_at, cursor_id = previous_id,
        upper_received_at = upper_at, upper_id = high_id
    WHERE singleton;
END
$$;

CREATE FUNCTION public.delete_youtube_channel_photo_variant_retention_batch(requested_cutoff timestamp with time zone, requested_limit integer) RETURNS TABLE(deleted_received_at timestamp with time zone)
    LANGUAGE sql SECURITY DEFINER
    SET search_path TO 'pg_catalog'
    AS $$
    WITH candidates AS (
        SELECT variant.channel_id, variant.kind, variant.provider, variant.scheduled_for
        FROM public.youtube_channel_photo_variants AS variant
        WHERE variant.received_at < requested_cutoff
        ORDER BY variant.received_at
        LIMIT CASE
            WHEN requested_limit BETWEEN 1 AND 1000 THEN requested_limit
            ELSE 0
        END
        FOR UPDATE OF variant SKIP LOCKED
    )
    DELETE FROM public.youtube_channel_photo_variants AS variant
    USING candidates AS candidate
    WHERE variant.channel_id = candidate.channel_id
      AND variant.kind = candidate.kind
      AND variant.provider = candidate.provider
      AND variant.scheduled_for = candidate.scheduled_for
    RETURNING variant.received_at
$$;

CREATE FUNCTION public.delete_youtube_channel_profile_evidence_retention_batch(requested_cutoff timestamp with time zone, requested_limit integer) RETURNS TABLE(deleted_received_at timestamp with time zone)
    LANGUAGE sql SECURITY DEFINER
    SET search_path TO 'pg_catalog'
    AS $$
    WITH candidates AS (
        SELECT evidence.channel_id, evidence.scheduled_for, evidence.provider
        FROM public.youtube_channel_profile_evidence AS evidence
        WHERE evidence.received_at < requested_cutoff
        ORDER BY evidence.received_at
        LIMIT CASE
            WHEN requested_limit BETWEEN 1 AND 1000 THEN requested_limit
            ELSE 0
        END
        FOR UPDATE OF evidence SKIP LOCKED
    )
    DELETE FROM public.youtube_channel_profile_evidence AS evidence
    USING candidates AS candidate
    WHERE evidence.channel_id = candidate.channel_id
      AND evidence.scheduled_for = candidate.scheduled_for
      AND evidence.provider = candidate.provider
    RETURNING evidence.received_at
$$;

CREATE FUNCTION public.delete_youtube_content_absence_slot_retention_batch(requested_cutoff timestamp with time zone, requested_limit integer) RETURNS TABLE(deleted_scheduled_for timestamp with time zone)
    LANGUAGE sql SECURITY DEFINER
    SET search_path TO 'pg_catalog'
    AS $$
    WITH active_old_content AS (
        SELECT 1
        FROM public.source_observation_queue AS queue
        JOIN public.source_observations AS observation
          ON observation.id = queue.observation_id
        WHERE queue.status = 'PENDING'
          AND observation.observation_kind_id IN (SELECT kind.id FROM public.source_observation_kinds AS kind WHERE kind.name IN ('video_list', 'shorts_list'))
          AND COALESCE(observation.source_event_at, observation.scheduled_for) < requested_cutoff
        LIMIT 1
    ),
    processing_old_content AS (
        SELECT 1
        FROM public.source_observation_queue AS queue
        JOIN public.source_observations AS observation
          ON observation.id = queue.observation_id
        WHERE queue.status = 'PROCESSING'
          AND observation.observation_kind_id IN (SELECT kind.id FROM public.source_observation_kinds AS kind WHERE kind.name IN ('video_list', 'shorts_list'))
          AND COALESCE(observation.source_event_at, observation.scheduled_for) < requested_cutoff
        LIMIT 1
    ),
    candidates AS (
        SELECT slot.channel_id, slot.observation_kind, slot.scheduled_for
        FROM public.youtube_content_absence_slots AS slot
        WHERE slot.scheduled_for < requested_cutoff
          AND NOT EXISTS (SELECT 1 FROM active_old_content)
          AND NOT EXISTS (SELECT 1 FROM processing_old_content)
        ORDER BY slot.scheduled_for
        LIMIT CASE
            WHEN requested_limit BETWEEN 1 AND 1000 THEN requested_limit
            ELSE 0
        END
        FOR UPDATE OF slot SKIP LOCKED
    )
    DELETE FROM public.youtube_content_absence_slots AS slot
    USING candidates AS candidate
    WHERE slot.channel_id = candidate.channel_id
      AND slot.observation_kind = candidate.observation_kind
      AND slot.scheduled_for = candidate.scheduled_for
    RETURNING slot.scheduled_for
$$;

CREATE FUNCTION public.delete_youtube_live_absence_slot_retention_batch(requested_cutoff timestamp with time zone, requested_limit integer) RETURNS TABLE(deleted_id bigint)
    LANGUAGE sql SECURITY DEFINER
    SET search_path TO 'pg_catalog'
    AS $$
    WITH active_old_live AS (
        SELECT 1
        FROM public.source_observation_queue AS queue
        JOIN public.source_observations AS observation
          ON observation.id = queue.observation_id
        WHERE queue.status = 'PENDING'
          AND observation.observation_kind_id IN (SELECT kind.id FROM public.source_observation_kinds AS kind WHERE kind.name IN ('live_snapshot'))
          AND COALESCE(observation.source_event_at, observation.scheduled_for) < requested_cutoff
        LIMIT 1
    ),
    processing_old_live AS (
        SELECT 1
        FROM public.source_observation_queue AS queue
        JOIN public.source_observations AS observation
          ON observation.id = queue.observation_id
        WHERE queue.status = 'PROCESSING'
          AND observation.observation_kind_id IN (SELECT kind.id FROM public.source_observation_kinds AS kind WHERE kind.name IN ('live_snapshot'))
          AND COALESCE(observation.source_event_at, observation.scheduled_for) < requested_cutoff
        LIMIT 1
    ),
    candidates AS (
        SELECT slot.observation_id
        FROM public.youtube_live_absence_slots AS slot
        WHERE slot.scheduled_for < requested_cutoff
          AND NOT EXISTS (SELECT 1 FROM active_old_live)
          AND NOT EXISTS (SELECT 1 FROM processing_old_live)
        ORDER BY slot.scheduled_for, slot.observation_id
        LIMIT CASE
            WHEN requested_limit BETWEEN 1 AND 1000 THEN requested_limit
            ELSE 0
        END
        FOR UPDATE OF slot SKIP LOCKED
    )
    DELETE FROM public.youtube_live_absence_slots AS slot
    USING candidates AS candidate
    WHERE slot.observation_id = candidate.observation_id
      AND slot.scheduled_for < requested_cutoff
    RETURNING slot.observation_id
$$;

CREATE FUNCTION public.enforce_source_observation_collector_fence() RETURNS trigger
    LANGUAGE plpgsql SECURITY DEFINER
    SET search_path TO 'pg_catalog'
    AS $$
DECLARE
    session_instance text := public.collector_session_instance();
BEGIN
    IF session_instance IS NULL THEN
        RETURN NEW;
    END IF;

    IF NOT EXISTS (
        SELECT 1
        FROM public.source_observation_provenances AS provenance
        JOIN public.youtube_collection_job_leases AS lease
          ON lease.job_key = provenance.job_key
        JOIN public.source_observation_providers AS provider_value
          ON provider_value.name = lease.provider
        WHERE provenance.id = NEW.provenance_id
          AND lease.collection_job_kind = provenance.collection_job_kind
          AND provider_value.id = NEW.provider_id
          AND lease.owner_instance = provenance.collector_instance
          AND pg_catalog.split_part(lease.owner_instance, ':', 1) = session_instance
          AND lease.fence_epoch = NEW.fence_epoch
          AND lease.projection_generation = NEW.projection_generation
          AND lease.slot_state = 'ACTIVE'
          AND lease.lease_expires_at > pg_catalog.transaction_timestamp()
    ) THEN
        RAISE EXCEPTION 'observation is not fenced by an active lease of the database identity'
            USING ERRCODE = '42501';
    END IF;

    RETURN NEW;
END
$$;

CREATE FUNCTION public.enforce_source_observation_collision_collector_identity() RETURNS trigger
    LANGUAGE plpgsql SECURITY DEFINER
    SET search_path TO 'pg_catalog'
    AS $$
DECLARE
    session_instance text := public.collector_session_instance();
BEGIN
    IF session_instance IS NOT NULL
       AND (pg_catalog.split_part(NEW.collector_instance, ':', 1) = session_instance) IS NOT TRUE THEN
        RAISE EXCEPTION 'observation collision does not match the database identity'
            USING ERRCODE = '42501';
    END IF;

    RETURN NEW;
END
$$;

CREATE FUNCTION public.enforce_source_observation_provenance_collector_identity() RETURNS trigger
    LANGUAGE plpgsql SECURITY DEFINER
    SET search_path TO 'pg_catalog'
    AS $$
DECLARE
    session_instance text := public.collector_session_instance();
BEGIN
    IF session_instance IS NOT NULL
       AND (pg_catalog.split_part(NEW.collector_instance, ':', 1) = session_instance) IS NOT TRUE THEN
        RAISE EXCEPTION 'observation provenance does not match the database identity'
            USING ERRCODE = '42501';
    END IF;

    RETURN NEW;
END
$$;

CREATE FUNCTION public.enforce_source_observation_queue_collector_fence() RETURNS trigger
    LANGUAGE plpgsql SECURITY DEFINER
    SET search_path TO 'pg_catalog'
    AS $$
DECLARE
    session_instance text := public.collector_session_instance();
BEGIN
    IF session_instance IS NULL THEN
        RETURN NEW;
    END IF;

    IF NOT EXISTS (
        SELECT 1
        FROM public.source_observations AS observation
        JOIN public.source_observation_provenances AS provenance
          ON provenance.id = observation.provenance_id
        JOIN public.youtube_collection_job_leases AS lease
          ON lease.job_key = provenance.job_key
        WHERE observation.id = NEW.observation_id
          AND lease.owner_instance = provenance.collector_instance
          AND pg_catalog.split_part(lease.owner_instance, ':', 1) = session_instance
          AND lease.fence_epoch = observation.fence_epoch
          AND lease.slot_state = 'ACTIVE'
          AND lease.lease_expires_at > pg_catalog.transaction_timestamp()
    ) THEN
        RAISE EXCEPTION 'observation queue insert is not fenced by an active lease of the database identity'
            USING ERRCODE = '42501';
    END IF;

    RETURN NEW;
END
$$;

CREATE FUNCTION public.enforce_youtube_collection_job_lease_collector_identity() RETURNS trigger
    LANGUAGE plpgsql SECURITY DEFINER
    SET search_path TO 'pg_catalog'
    AS $$
DECLARE
    session_instance text := public.collector_session_instance();
BEGIN
    IF session_instance IS NULL THEN
        RETURN NEW;
    END IF;

    IF (TG_OP = 'INSERT' OR NEW.owner_instance IS NOT NULL)
       AND (pg_catalog.split_part(NEW.owner_instance, ':', 1) = session_instance) IS NOT TRUE THEN
        RAISE EXCEPTION 'collector lease owner does not match the database identity'
            USING ERRCODE = '42501';
    END IF;

    IF TG_OP = 'INSERT' THEN
        RETURN NEW;
    END IF;

    IF ROW(NEW.job_key, NEW.provider, NEW.job_class, NEW.collection_job_kind, NEW.subject_key)
       IS DISTINCT FROM ROW(OLD.job_key, OLD.provider, OLD.job_class, OLD.collection_job_kind, OLD.subject_key) THEN
        RAISE EXCEPTION 'collector lease identity is immutable'
            USING ERRCODE = '42501';
    END IF;

    IF NEW.fence_epoch < OLD.fence_epoch THEN
        RAISE EXCEPTION 'collector lease fence cannot move backwards'
            USING ERRCODE = '42501';
    END IF;

    IF OLD.owner_instance IS NOT NULL
       AND pg_catalog.split_part(OLD.owner_instance, ':', 1) <> session_instance
       AND OLD.slot_state = 'ACTIVE'
       AND OLD.lease_expires_at > pg_catalog.clock_timestamp() THEN
        RAISE EXCEPTION 'collector cannot change an active lease of another collector'
            USING ERRCODE = '42501';
    END IF;

    IF NEW.owner_instance IS NOT NULL
       AND NEW.owner_instance IS DISTINCT FROM OLD.owner_instance
       AND NEW.fence_epoch <= OLD.fence_epoch THEN
        RAISE EXCEPTION 'collector lease takeover must advance the fence'
            USING ERRCODE = '42501';
    END IF;

    RETURN NEW;
END
$$;

CREATE FUNCTION public.event_grade_claim_catalog(p_region text, p_owner text, p_ttl_ms integer) RETURNS TABLE(job_key text, fence_epoch bigint, claimed_at timestamp with time zone, interrupted boolean)
    LANGUAGE plpgsql SECURITY DEFINER
    SET search_path TO 'pg_catalog'
    AS $$
DECLARE
    v_owner text := public.event_grade_collector_owner(p_owner);
    v_attempt_started timestamptz;
    v_key text := 'catalog:' || p_region;
BEGIN
    IF p_ttl_ms NOT BETWEEN 1000 AND 300000 THEN
        RAISE EXCEPTION 'event grade lease TTL is outside bounds' USING ERRCODE = '22023';
    END IF;
    SELECT r.catalog_attempt_started_at INTO v_attempt_started FROM public.event_grade_regions r WHERE r.region = p_region FOR UPDATE;
    IF NOT FOUND THEN
        RAISE EXCEPTION 'unknown event grade region' USING ERRCODE = '22023';
    END IF;
    INSERT INTO public.event_grade_collection_leases AS l (job_key, region, kind)
    VALUES (v_key, p_region, 'catalog') ON CONFLICT ON CONSTRAINT event_grade_collection_leases_pkey DO NOTHING;
    RETURN QUERY
    UPDATE public.event_grade_collection_leases AS l
    SET fence_epoch = l.fence_epoch + 1, owner_instance = v_owner,
        claimed_at = pg_catalog.statement_timestamp(),
        lease_expires_at = pg_catalog.statement_timestamp() + p_ttl_ms * interval '1 millisecond',
        catalog_interrupted = v_attempt_started IS NOT NULL
    WHERE l.job_key = v_key
      AND (l.owner_instance IS NULL OR l.lease_expires_at <= pg_catalog.statement_timestamp())
      AND (l.last_completed_at IS NULL OR l.last_completed_at <= pg_catalog.statement_timestamp() - interval '50 seconds')
    RETURNING l.job_key, l.fence_epoch, l.claimed_at, l.catalog_interrupted;
    IF FOUND THEN
        UPDATE public.event_grade_regions r SET catalog_attempt_started_at = pg_catalog.statement_timestamp() WHERE r.region = p_region;
    END IF;
END
$$;

CREATE FUNCTION public.event_grade_claim_cutoffs(p_region text, p_owner text, p_ttl_ms integer, p_limit integer) RETURNS TABLE(job_key text, event_id text, chapter_id text, final_after timestamp with time zone, binding_observed_at timestamp with time zone, fence_epoch bigint, claimed_at timestamp with time zone)
    LANGUAGE plpgsql SECURITY DEFINER
    SET search_path TO 'pg_catalog'
    AS $$
DECLARE
    v_owner text := public.event_grade_collector_owner(p_owner);
    v_catalog_observed timestamptz;
    v_now timestamptz := pg_catalog.statement_timestamp();
BEGIN
    IF p_ttl_ms NOT BETWEEN 1000 AND 300000 OR p_limit NOT BETWEEN 1 AND 3 THEN
        RAISE EXCEPTION 'event grade cutoff claim is outside bounds' USING ERRCODE = '22023';
    END IF;
    SELECT r.catalog_observed_at INTO v_catalog_observed FROM public.event_grade_regions r WHERE r.region = p_region FOR UPDATE;
    IF NOT FOUND THEN
        RAISE EXCEPTION 'unknown event grade region' USING ERRCODE = '22023';
    END IF;
    INSERT INTO public.event_grade_collection_leases AS l (job_key, region, kind, event_id, chapter_id)
    SELECT 'cutoff:' || c.region || ':' || c.event_id || ':' || c.chapter_id, c.region, 'cutoff', c.event_id, c.chapter_id
    FROM public.event_grade_chapters c
    WHERE c.region = p_region AND NOT c.binding_conflicted
      AND ((c.starts_at <= v_now AND c.ends_at > v_now)
           OR v_now BETWEEN greatest(c.event_ends_at, c.reveals_at) AND greatest(c.event_ends_at, c.reveals_at) + interval '24 hours')
    ON CONFLICT ON CONSTRAINT event_grade_collection_leases_pkey DO NOTHING;
    RETURN QUERY
    WITH candidates AS (
        SELECT l.job_key, greatest(c.event_ends_at, c.reveals_at) AS final_after
        FROM public.event_grade_chapters c
        JOIN public.event_grade_collection_leases l
          ON (l.region, l.event_id, l.chapter_id) = (c.region, c.event_id, c.chapter_id)
        WHERE c.region = p_region AND NOT c.binding_conflicted
          AND (l.owner_instance IS NULL OR l.lease_expires_at <= v_now)
          AND (
              (c.starts_at <= v_now AND c.ends_at > v_now AND v_catalog_observed >= v_now - interval '2 minutes')
              OR (v_now BETWEEN greatest(c.event_ends_at, c.reveals_at) AND greatest(c.event_ends_at, c.reveals_at) + interval '24 hours'
                  AND NOT EXISTS (
                      SELECT FROM public.event_grade_borders b
                      WHERE (b.region, b.event_id, b.chapter_id) = (c.region, c.event_id, c.chapter_id)
                        AND b.board_kind = 'marathon_score' AND b.is_final)
                  AND NOT EXISTS (
                      SELECT FROM public.event_grade_observations o
                      JOIN public.event_grade_consumer_offsets co ON co.region = o.region
                      WHERE o.job_key = l.job_key AND o.kind = 'cutoff' AND o.seq > co.applied_seq
                        AND o.payload -> 'final' = 'true'::jsonb))
          )
        ORDER BY l.last_completed_at NULLS FIRST, final_after, c.event_id, c.chapter_id
        LIMIT p_limit
        FOR UPDATE OF l
    )
    UPDATE public.event_grade_collection_leases AS l
    SET fence_epoch = l.fence_epoch + 1, owner_instance = v_owner, claimed_at = v_now,
        lease_expires_at = v_now + p_ttl_ms * interval '1 millisecond'
    FROM candidates
    WHERE l.job_key = candidates.job_key
    RETURNING l.job_key, l.event_id::text, l.chapter_id::text, candidates.final_after, v_catalog_observed, l.fence_epoch, l.claimed_at;
END
$$;

CREATE FUNCTION public.event_grade_collector_owner(p_owner text) RETURNS text
    LANGUAGE plpgsql STABLE
    SET search_path TO 'pg_catalog'
    AS $$
DECLARE
    session_instance text;
BEGIN
    IF session_user <> 'hololive_collector_c' THEN
        RAISE EXCEPTION 'event grade collection is reserved for collector c' USING ERRCODE = '42501';
    END IF;
    session_instance := public.collector_session_instance();
    IF p_owner IS NULL OR length(p_owner) NOT BETWEEN 1 AND 128 OR session_instance IS NULL
       OR pg_catalog.split_part(p_owner, ':', 1) <> session_instance
       OR pg_catalog.split_part(p_owner, ':', 2) = '' THEN
        RAISE EXCEPTION 'event grade lease owner does not match the database identity' USING ERRCODE = '42501';
    END IF;
    RETURN p_owner;
END
$$;

CREATE FUNCTION public.event_grade_publish(p_job_key text, p_owner text, p_epoch bigint, p_started_at timestamp with time zone, p_observed_at timestamp with time zone, p_payload jsonb) RETURNS bigint
    LANGUAGE plpgsql SECURITY DEFINER
    SET search_path TO 'pg_catalog'
    AS $$
DECLARE
    v_owner text := public.event_grade_collector_owner(p_owner);
    lease record;
    existing record;
    lease_region text;
    next_seq bigint;
    body jsonb := p_payload;
    now_at timestamptz := pg_catalog.statement_timestamp();
BEGIN
    SELECT l.region INTO lease_region FROM public.event_grade_collection_leases l WHERE l.job_key = p_job_key;
    IF NOT FOUND THEN
        RAISE EXCEPTION 'event grade lease does not exist' USING ERRCODE = '42501';
    END IF;
    PERFORM pg_catalog.pg_advisory_xact_lock(20261121, CASE lease_region WHEN 'jp' THEN 1 WHEN 'us' THEN 2 ELSE 3 END);
    PERFORM 1 FROM public.event_grade_regions r WHERE r.region = lease_region FOR UPDATE;
    SELECT l.job_key, l.region, l.kind, l.event_id, l.chapter_id, l.fence_epoch, l.owner_instance,
           l.claimed_at, l.lease_expires_at, l.catalog_interrupted
    INTO lease FROM public.event_grade_collection_leases l WHERE l.job_key = p_job_key FOR UPDATE;

    SELECT o.seq, o.started_at, o.observed_at, o.payload INTO existing FROM public.event_grade_observations o
    WHERE o.job_key = p_job_key AND o.owner_instance = v_owner AND o.fence_epoch = p_epoch;
    IF FOUND THEN
        IF existing.started_at = p_started_at AND existing.observed_at = p_observed_at
           AND existing.payload - 'quarantine_missing' = p_payload - 'quarantine_missing' THEN
            RETURN existing.seq;
        END IF;
        RAISE EXCEPTION 'event grade observation conflicts with the published execution' USING ERRCODE = '23505';
    END IF;

    IF lease.owner_instance IS DISTINCT FROM v_owner OR lease.fence_epoch <> p_epoch
       OR lease.lease_expires_at <= now_at THEN
        RAISE EXCEPTION 'event grade lease proof is not current' USING ERRCODE = '42501';
    END IF;
    IF p_started_at IS NULL OR p_observed_at IS NULL OR p_started_at < pg_catalog.date_trunc('milliseconds', lease.claimed_at) - interval '2 seconds'
       OR p_started_at > p_observed_at OR p_observed_at > now_at + interval '2 seconds' THEN
        RAISE EXCEPTION 'event grade observation timing is invalid' USING ERRCODE = '22023';
    END IF;

    IF lease.kind = 'cutoff' THEN
        IF p_payload->>'event_id' IS DISTINCT FROM lease.event_id OR p_payload->>'chapter_id' IS DISTINCT FROM lease.chapter_id THEN
            RAISE EXCEPTION 'event grade cutoff payload does not match the claimed target' USING ERRCODE = '22023';
        END IF;
        IF NOT EXISTS (
            SELECT FROM public.event_grade_chapters c
            WHERE (c.region, c.event_id, c.chapter_id) = (lease.region, lease.event_id, lease.chapter_id)
              AND NOT c.binding_conflicted
              AND ((c.starts_at <= lease.claimed_at AND c.ends_at > lease.claimed_at)
                   OR lease.claimed_at BETWEEN greatest(c.event_ends_at, c.reveals_at)
                                           AND greatest(c.event_ends_at, c.reveals_at) + interval '24 hours')
        ) THEN
            RAISE EXCEPTION 'event grade cutoff target left its collection window after the claim' USING ERRCODE = '22023';
        END IF;
    ELSE
        IF jsonb_typeof(p_payload->'quarantine_missing') IS DISTINCT FROM 'boolean' THEN
            RAISE EXCEPTION 'event grade catalog payload is invalid' USING ERRCODE = '22023';
        END IF;
        body := p_payload || jsonb_build_object('quarantine_missing', (p_payload->>'quarantine_missing')::boolean OR lease.catalog_interrupted);
        UPDATE public.event_grade_regions r
        SET catalog_observed_at = greatest(r.catalog_observed_at, p_observed_at), catalog_attempt_started_at = NULL
        WHERE r.region = lease.region;
    END IF;

    UPDATE public.event_grade_regions r SET published_seq = r.published_seq + 1
    WHERE r.region = lease.region RETURNING r.published_seq INTO next_seq;
    INSERT INTO public.event_grade_observations(region, seq, schema_version, kind, job_key, scheduled_for, owner_instance,
        fence_epoch, started_at, observed_at, published_at, payload)
    VALUES (lease.region, next_seq, 1, lease.kind, lease.job_key, lease.claimed_at, v_owner, lease.fence_epoch,
        p_started_at, p_observed_at, now_at, body);
    DELETE FROM public.event_grade_observations o
    USING (SELECT e.region, e.seq, e.published_at
           FROM public.event_grade_observations e
           WHERE e.region = lease.region
             AND e.seq <= (SELECT c.applied_seq FROM public.event_grade_consumer_offsets c WHERE c.region = lease.region)
           ORDER BY e.seq LIMIT 100) AS oldest
    WHERE (o.region, o.seq) = (oldest.region, oldest.seq)
      AND oldest.published_at < now_at - interval '30 days';
    UPDATE public.event_grade_collection_leases l
    SET owner_instance = NULL, claimed_at = NULL, lease_expires_at = NULL, catalog_interrupted = false, last_completed_at = now_at
    WHERE l.job_key = lease.job_key;
    RETURN next_seq;
END
$$;

CREATE FUNCTION public.event_grade_release(p_job_key text, p_owner text, p_epoch bigint) RETURNS boolean
    LANGUAGE plpgsql SECURITY DEFINER
    SET search_path TO 'pg_catalog'
    AS $$
DECLARE
    v_owner text := public.event_grade_collector_owner(p_owner);
BEGIN
    UPDATE public.event_grade_collection_leases AS l
    SET owner_instance = NULL, claimed_at = NULL, lease_expires_at = NULL
    WHERE l.job_key = p_job_key AND l.owner_instance = v_owner AND l.fence_epoch = p_epoch;
    RETURN FOUND;
END
$$;

CREATE FUNCTION public.guard_youtube_collection_runtime_bundles() RETURNS trigger
    LANGUAGE plpgsql SECURITY DEFINER
    SET search_path TO 'pg_catalog', 'pg_temp'
    AS $$
BEGIN
    PERFORM public.lock_youtube_collection_runtime_bundles();
    RETURN NULL;
END
$$;

CREATE FUNCTION public.lock_current_youtube_collection_projection() RETURNS TABLE(generation bigint)
    LANGUAGE plpgsql SECURITY DEFINER
    SET search_path TO 'pg_catalog'
    AS $$
#variable_conflict use_column
BEGIN
    IF pg_catalog.current_setting('transaction_isolation') <> 'read committed' THEN
        RAISE EXCEPTION 'youtube collection projection readers require read committed transactions';
    END IF;
    PERFORM pg_catalog.pg_advisory_xact_lock_shared(pg_catalog.hashtextextended('youtube_collection_projection', 0));

    RETURN QUERY
    SELECT projection.generation
    FROM public.youtube_collection_projection_generations AS projection
    WHERE projection.status = 'CURRENT'
      AND projection.valid_until > pg_catalog.clock_timestamp();
END
$$;

CREATE FUNCTION public.lock_observation_contract(requested_provider text, requested_observation_kind text) RETURNS TABLE(current_schema_version smallint, current_generation bigint)
    LANGUAGE sql SECURITY DEFINER
    SET search_path TO 'pg_catalog'
    AS $$
    SELECT contract.current_schema_version,
           contract.current_generation
    FROM public.observation_contract_generations AS contract
    WHERE contract.provider = requested_provider
      AND contract.observation_kind = requested_observation_kind
    FOR SHARE OF contract
$$;

CREATE FUNCTION public.lock_source_observation(requested_observation_id bigint) RETURNS TABLE(provider text, observation_kind text, subject_key text, observation_key text, schema_version smallint, contract_generation bigint, evidence_sha256 text)
    LANGUAGE sql SECURITY DEFINER
    SET search_path TO 'pg_catalog'
    AS $$
    SELECT provider_value.name, kind.name, observation.subject_key,
           encode(observation.observation_key, 'hex'), observation.schema_version, observation.contract_generation,
           encode(observation.evidence_sha256, 'hex')
    FROM public.source_observations observation
    JOIN public.source_observation_providers AS provider_value ON provider_value.id = observation.provider_id
    JOIN public.source_observation_kinds AS kind ON kind.id = observation.observation_kind_id
    WHERE observation.id = requested_observation_id
    FOR SHARE OF observation
$$;

CREATE FUNCTION public.lock_source_observation_identity(requested_provider text, requested_observation_kind text, requested_subject_key text, requested_observation_key text, requested_schema_version smallint, requested_contract_generation bigint) RETURNS TABLE(id bigint, evidence_sha256 text)
    LANGUAGE sql SECURITY DEFINER ROWS 1
    SET search_path TO 'pg_catalog'
    AS $$
    SELECT observation.id, encode(observation.evidence_sha256, 'hex')
    FROM public.source_observations observation
    WHERE observation.provider_id = (SELECT v.id FROM public.source_observation_providers AS v WHERE v.name = requested_provider)
      AND observation.observation_kind_id = (SELECT v.id FROM public.source_observation_kinds AS v WHERE v.name = requested_observation_kind)
      AND observation.subject_key = requested_subject_key
      AND observation.observation_key = decode(requested_observation_key, 'hex')
      AND observation.schema_version = requested_schema_version
      AND observation.contract_generation = requested_contract_generation
    FOR SHARE OF observation
$$;

CREATE FUNCTION public.lock_source_observation_payload(requested_kind text, requested_version smallint, requested_digest bytea, expected_payload jsonb) RETURNS TABLE(id bigint)
    LANGUAGE plpgsql SECURITY DEFINER ROWS 1
    SET search_path TO 'pg_catalog'
    AS $$
DECLARE
    stored_payload jsonb;
BEGIN
    SELECT candidate.id, candidate.payload
    INTO id, stored_payload
    FROM public.source_observation_payloads AS candidate
    WHERE candidate.observation_kind = requested_kind
      AND candidate.schema_version = requested_version
      AND candidate.canonical_profile = 'source-observation-canonical-json-v1'
      AND candidate.payload_sha256 = requested_digest
    FOR KEY SHARE OF candidate;
    IF FOUND THEN
        IF stored_payload IS DISTINCT FROM expected_payload THEN
            RAISE EXCEPTION 'source observation payload digest collision or content mismatch';
        END IF;
        RETURN NEXT;
    END IF;
END
$$;

CREATE FUNCTION public.lock_youtube_collection_runtime_bundles() RETURNS void
    LANGUAGE plpgsql SECURITY DEFINER
    SET search_path TO 'pg_catalog', 'pg_temp'
    AS $$
BEGIN
    IF pg_catalog.current_setting('transaction_isolation') <> 'read committed' THEN
        RAISE EXCEPTION 'youtube collection projection writers require read committed transactions';
    END IF;
    PERFORM pg_catalog.pg_advisory_xact_lock(pg_catalog.hashtextextended('youtube_collection_projection', 0));
END
$$;

CREATE FUNCTION public.lock_youtube_live_runtime_state() RETURNS void
    LANGUAGE plpgsql SECURITY DEFINER
    SET search_path TO 'pg_catalog', 'pg_temp'
    AS $$
BEGIN
    PERFORM pg_catalog.pg_advisory_xact_lock(pg_catalog.hashtextextended('youtube_live_runtime_global', 0));
END
$$;

CREATE FUNCTION public.lock_youtube_live_runtime_state_shared() RETURNS void
    LANGUAGE plpgsql SECURITY DEFINER
    SET search_path TO 'pg_catalog', 'pg_temp'
    AS $$
BEGIN
    PERFORM pg_catalog.pg_advisory_xact_lock_shared(pg_catalog.hashtextextended('youtube_live_runtime_global', 0));
END
$$;

CREATE FUNCTION public.notification_template_row_version() RETURNS trigger
    LANGUAGE plpgsql
    AS $$
BEGIN
    IF (NEW.body, NEW.template_key, NEW.channel_id, NEW.format_variant, NEW.id)
        IS DISTINCT FROM (OLD.body, OLD.template_key, OLD.channel_id, OLD.format_variant, OLD.id) THEN
        NEW.row_version := OLD.row_version + 1;
    ELSE
        NEW.row_version := OLD.row_version;
    END IF;
    RETURN NEW;
END;
$$;

CREATE FUNCTION public.record_alarm_dispatch_closeout(p_receipt_id uuid, p_addressed_delivery_id bigint, p_expected_target_ids bigint[], p_expected_sha256 text, p_operator_id text, p_reason text) RETURNS void
    LANGUAGE plpgsql
    AS $_$
DECLARE
    unit_id bigint;
    locked_count integer;
    snapshot record;
BEGIN
    IF current_setting('transaction_isolation') <> 'serializable' THEN
        RAISE EXCEPTION 'alarm dispatch closeout requires serializable transaction';
    END IF;
    IF p_receipt_id IS NULL OR p_addressed_delivery_id IS NULL OR p_addressed_delivery_id <= 0
       OR p_expected_target_ids IS NULL OR cardinality(p_expected_target_ids) NOT BETWEEN 1 AND 100
       OR p_expected_sha256 IS NULL OR p_expected_sha256 !~ '^[0-9a-f]{64}$'
       OR p_operator_id IS NULL OR length(btrim(p_operator_id)) NOT BETWEEN 1 AND 128
       OR p_operator_id <> btrim(p_operator_id) OR p_operator_id ~ '[[:cntrl:]]'
       OR p_reason IS NULL OR length(btrim(p_reason)) NOT BETWEEN 1 AND 1024
       OR p_reason <> btrim(p_reason) OR p_reason ~ '[[:cntrl:]]' THEN
        RAISE EXCEPTION 'invalid alarm dispatch closeout request';
    END IF;
    IF array_position(p_expected_target_ids, p_addressed_delivery_id) IS NULL THEN
        RAISE EXCEPTION 'addressed delivery missing from reviewed targets';
    END IF;

    SELECT d.send_unit_id INTO unit_id
    FROM public.alarm_dispatch_deliveries d WHERE d.id = p_addressed_delivery_id FOR UPDATE;
    IF NOT FOUND OR unit_id IS NULL THEN
        RAISE EXCEPTION 'addressed delivery or send unit missing';
    END IF;
    PERFORM d.id FROM public.alarm_dispatch_deliveries d
    WHERE d.send_unit_id = unit_id ORDER BY d.id LIMIT 101 FOR UPDATE OF d;
    GET DIAGNOSTICS locked_count = ROW_COUNT;
    SELECT s.send_unit_id, s.target_ids, s.target_revisions, s.status_metadata,
           s.original_sha256, s.member_count INTO snapshot
    FROM public.alarm_dispatch_closeout_snapshot(p_addressed_delivery_id) AS s;
    IF NOT FOUND OR snapshot.send_unit_id <> unit_id OR snapshot.member_count <> locked_count
       OR snapshot.member_count > 100
       OR snapshot.target_ids IS DISTINCT FROM p_expected_target_ids
       OR snapshot.original_sha256 IS DISTINCT FROM p_expected_sha256 THEN
        RAISE EXCEPTION 'reviewed closeout snapshot changed';
    END IF;
    IF EXISTS (
        SELECT 1 FROM public.alarm_dispatch_deliveries d
        WHERE d.id = ANY(snapshot.target_ids)
          AND (d.status <> 'quarantined' OR d.cancelled_at IS NOT NULL)
    ) THEN
        RAISE EXCEPTION 'closeout requires only quarantined, uncancelled targets';
    END IF;
    IF EXISTS (SELECT 1 FROM public.alarm_dispatch_closeout_receipts r WHERE r.send_unit_id = unit_id) THEN
        RAISE EXCEPTION 'send unit already has a closeout receipt';
    END IF;
    INSERT INTO public.alarm_dispatch_closeout_receipts (
        receipt_id, send_unit_id, addressed_delivery_id, target_ids,
        target_revisions, status_metadata, original_sha256, operator_id, reason
    ) VALUES (
        p_receipt_id, unit_id, p_addressed_delivery_id, snapshot.target_ids,
        snapshot.target_revisions, snapshot.status_metadata, snapshot.original_sha256,
        p_operator_id, p_reason
    );
END
$_$;

CREATE FUNCTION public.record_youtube_live_review(p_receipt_id uuid, p_video_id text, p_expected_sha256 text, p_operator_id text, p_reason text) RETURNS void
    LANGUAGE plpgsql
    AS $_$
DECLARE
    snapshot record;
BEGIN
    IF current_setting('transaction_isolation') <> 'read committed' THEN
        RAISE EXCEPTION 'live review requires read committed transaction';
    END IF;
    IF p_receipt_id IS NULL OR p_video_id IS NULL OR length(p_video_id) NOT BETWEEN 1 AND 128
       OR p_expected_sha256 IS NULL OR p_expected_sha256 !~ '^[0-9a-f]{64}$'
       OR p_operator_id IS NULL OR length(p_operator_id) NOT BETWEEN 1 AND 128
       OR p_operator_id <> btrim(p_operator_id) OR p_operator_id ~ '[[:cntrl:]]'
       OR p_reason IS NULL OR length(p_reason) NOT BETWEEN 1 AND 1024
       OR p_reason <> btrim(p_reason) OR p_reason ~ '[[:cntrl:]]' THEN
        RAISE EXCEPTION 'invalid live review request';
    END IF;
    PERFORM public.lock_youtube_live_runtime_state();
    PERFORM video_id FROM public.youtube_live_sessions WHERE video_id = p_video_id FOR UPDATE;
    IF NOT FOUND THEN
        RAISE EXCEPTION 'reviewed live session missing';
    END IF;
    PERFORM video_id FROM public.youtube_live_reconciliation_heads WHERE video_id = p_video_id FOR UPDATE;
    PERFORM video_id FROM public.youtube_live_pending_ends WHERE video_id = p_video_id FOR UPDATE;
    PERFORM video_id FROM public.youtube_video_availability WHERE video_id = p_video_id FOR UPDATE;
    SELECT reviewed.original_snapshot,reviewed.snapshot_sha256,reviewed.evidence_refs,reviewed.reviewable
    INTO snapshot FROM public.youtube_live_review_snapshot(p_video_id) reviewed;
    IF snapshot.snapshot_sha256 IS DISTINCT FROM p_expected_sha256 OR NOT snapshot.reviewable THEN
        RAISE EXCEPTION 'reviewed live snapshot changed or is not unresolved';
    END IF;
    INSERT INTO public.youtube_live_review_receipts
        (receipt_id,video_id,snapshot_sha256,original_snapshot,evidence_refs,disposition,operator_id,reason)
    VALUES (p_receipt_id,p_video_id,snapshot.snapshot_sha256,snapshot.original_snapshot,
            snapshot.evidence_refs,'closed_unresolved',p_operator_id,p_reason);
    PERFORM public.refresh_youtube_live_runtime_state(ARRAY[p_video_id]);
END
$_$;

CREATE FUNCTION public.refresh_youtube_live_runtime_state(p_video_ids text[]) RETURNS void
    LANGUAGE plpgsql SECURITY DEFINER
    SET search_path TO 'pg_catalog', 'pg_temp'
    AS $$
BEGIN
    IF pg_catalog.current_setting('transaction_isolation') <> 'read committed' THEN
        RAISE EXCEPTION 'live runtime refresh requires read committed transaction';
    END IF;
    IF p_video_ids IS NULL OR pg_catalog.cardinality(p_video_ids) = 0 THEN
        RETURN;
    END IF;
    PERFORM pg_catalog.pg_advisory_xact_lock(pg_catalog.hashtext('youtube_live_runtime_video'), ordered.bucket)
    FROM (SELECT DISTINCT (pg_catalog.hashtextextended(input.video_id, 0) & 1023)::integer AS bucket
          FROM pg_catalog.unnest(p_video_ids) AS input(video_id)
          WHERE input.video_id IS NOT NULL
          ORDER BY 1) AS ordered;

    DELETE FROM public.youtube_live_runtime_state state
    WHERE state.video_id=ANY(p_video_ids)
      AND NOT EXISTS (SELECT 1 FROM public.youtube_live_sessions session
          WHERE session.video_id=state.video_id AND session.status IN ('LIVE','UPCOMING'))
      AND NOT EXISTS (SELECT 1 FROM public.youtube_live_reconciliation_heads head
          WHERE head.video_id=state.video_id AND head.status IN ('LIVE','UPCOMING'));

    INSERT INTO public.youtube_live_runtime_state AS state
        (video_id,channel_id,session_status,head_status,scheduled_start_time,lifecycle_origin,
         last_live_positive_at,last_live_positive_seen_at,last_upcoming_positive_at,last_upcoming_positive_seen_at,
         availability_at,availability_seen_at,unresolvable_since,reviewed_at)
    SELECT ids.video_id,session.channel_id,session.status,head.status,session.scheduled_start_time,session.lifecycle_origin,
           head.last_live_positive_at,head.last_live_positive_seen_at,head.last_upcoming_positive_at,head.last_upcoming_positive_seen_at,
           availability.effective_at,availability.observed_at,head.unresolvable_since,review.reviewed_at
    FROM (SELECT DISTINCT unnest(p_video_ids) AS video_id) ids
    LEFT JOIN public.youtube_live_sessions session USING (video_id)
    LEFT JOIN public.youtube_live_reconciliation_heads head USING (video_id)
    LEFT JOIN public.youtube_live_pending_ends pending USING (video_id)
    LEFT JOIN public.youtube_video_availability availability USING (video_id)
    LEFT JOIN LATERAL (
        SELECT max(receipt.recorded_at) AS reviewed_at
        FROM public.youtube_live_review_receipt_facts receipt
        WHERE receipt.video_id=ids.video_id
          AND session.status='UPCOMING'
          AND (head.video_id IS NULL OR head.status=session.status)
          AND (session.lifecycle_origin<>'observed' OR head.video_id IS NOT NULL)
          AND availability.video_id IS NOT NULL
          AND NOT COALESCE(GREATEST(head.last_upcoming_positive_at,head.last_live_positive_at)>=availability.effective_at,false)
          AND receipt.facts=public.youtube_live_review_source_facts(
              session.video_id,session.channel_id,session.status,session.lifecycle_origin,
              session.title,session.topic_id,session.is_premiere,session.scheduled_start_time,
              session.started_at,session.ended_at,session.live_first_seen_at,head.video_id,
              head.status,head.last_upcoming_positive_at,head.last_upcoming_positive_seen_at,head.last_live_positive_at,
              head.last_live_positive_seen_at,head.last_end_evidence_at,head.last_complete_absence_at,head.last_absence_scheduled_for,
              head.first_absence_scheduled_for,head.second_absence_scheduled_for,head.consecutive_absence_slots,head.last_absence_observation_id,
              head.end_candidate_kind,head.end_candidate_observation_id,head.ended_at,head.end_reason,
              pending.video_id,pending.channel_id,pending.kind,pending.observation_id,
              pending.effective_at,pending.scheduled_for,pending.ended_at,pending.negative_eligible,
              pending.scope_covers,availability.availability)
    ) review ON true
    WHERE session.status IN ('LIVE','UPCOMING') OR head.status IN ('LIVE','UPCOMING')
    ORDER BY ids.video_id COLLATE "C"
    ON CONFLICT (video_id) DO UPDATE SET
        channel_id=EXCLUDED.channel_id,session_status=EXCLUDED.session_status,head_status=EXCLUDED.head_status,
        scheduled_start_time=EXCLUDED.scheduled_start_time,lifecycle_origin=EXCLUDED.lifecycle_origin,
        last_live_positive_at=EXCLUDED.last_live_positive_at,last_live_positive_seen_at=EXCLUDED.last_live_positive_seen_at,
        last_upcoming_positive_at=EXCLUDED.last_upcoming_positive_at,last_upcoming_positive_seen_at=EXCLUDED.last_upcoming_positive_seen_at,
        availability_at=EXCLUDED.availability_at,availability_seen_at=EXCLUDED.availability_seen_at,
        unresolvable_since=EXCLUDED.unresolvable_since,reviewed_at=EXCLUDED.reviewed_at
    WHERE state IS DISTINCT FROM EXCLUDED;
END
$$;

CREATE FUNCTION public.reject_alarm_dispatch_closeout_receipt_change() RETURNS trigger
    LANGUAGE plpgsql
    AS $$
BEGIN
    RAISE EXCEPTION 'alarm dispatch closeout receipts are append-only';
END
$$;

CREATE FUNCTION public.reject_youtube_live_review_receipt_change() RETURNS trigger
    LANGUAGE plpgsql
    AS $$
BEGIN
    RAISE EXCEPTION 'live review receipts are append-only';
END
$$;

CREATE FUNCTION public.require_source_observation_payload(requested_id bigint, requested_kind text, requested_version smallint, actual_kind text, actual_version smallint, actual_profile text, actual_digest bytea, actual_payload jsonb) RETURNS jsonb
    LANGUAGE plpgsql STABLE SECURITY DEFINER
    SET search_path TO 'pg_catalog'
    AS $$
BEGIN
    IF actual_payload IS NULL OR actual_kind IS DISTINCT FROM requested_kind
       OR actual_version IS DISTINCT FROM requested_version
       OR actual_profile IS DISTINCT FROM 'source-observation-canonical-json-v1'
       OR actual_digest IS NULL OR octet_length(actual_digest) <> 32 THEN
        RAISE EXCEPTION 'missing or corrupt source observation payload for observation %', requested_id;
    END IF;
    RETURN actual_payload;
END
$$;

CREATE FUNCTION public.source_observation_decision_id(requested_name text) RETURNS smallint
    LANGUAGE plpgsql SECURITY DEFINER
    SET search_path TO 'pg_catalog'
    AS $$
DECLARE
    resolved smallint;
BEGIN
    FOR attempt IN 1..3 LOOP
        SELECT decision.id INTO resolved FROM public.source_observation_decisions decision WHERE decision.name = requested_name;
        IF FOUND THEN
            RETURN resolved;
        END IF;
        INSERT INTO public.source_observation_decisions (name) VALUES (requested_name)
        ON CONFLICT (name) DO NOTHING
        RETURNING id INTO resolved;
        IF resolved IS NOT NULL THEN
            RETURN resolved;
        END IF;
    END LOOP;
    RAISE EXCEPTION 'source observation decision could not be resolved' USING ERRCODE = '40001';
END
$$;

CREATE FUNCTION public.source_observation_entity_kind_id(requested_name text) RETURNS smallint
    LANGUAGE plpgsql SECURITY DEFINER
    SET search_path TO 'pg_catalog'
    AS $$
DECLARE
    resolved smallint;
BEGIN
    FOR attempt IN 1..3 LOOP
        SELECT kind.id INTO resolved FROM public.source_observation_entity_kinds kind WHERE kind.name = requested_name;
        IF FOUND THEN
            RETURN resolved;
        END IF;
        INSERT INTO public.source_observation_entity_kinds (name) VALUES (requested_name)
        ON CONFLICT (name) DO NOTHING
        RETURNING id INTO resolved;
        IF resolved IS NOT NULL THEN
            RETURN resolved;
        END IF;
    END LOOP;
    RAISE EXCEPTION 'source observation entity kind could not be resolved' USING ERRCODE = '40001';
END
$$;

CREATE FUNCTION public.source_observation_provenance_id(requested_job_key text, requested_collector_instance text, requested_collection_job_kind text) RETURNS integer
    LANGUAGE plpgsql SECURITY DEFINER
    SET search_path TO 'pg_catalog'
    AS $$
DECLARE
    resolved integer;
BEGIN
    FOR attempt IN 1..3 LOOP
        SELECT provenance.id INTO resolved
        FROM public.source_observation_provenances provenance
        WHERE provenance.job_key = requested_job_key
          AND provenance.collector_instance = requested_collector_instance
          AND provenance.collection_job_kind = requested_collection_job_kind
        FOR KEY SHARE OF provenance;
        IF FOUND THEN
            RETURN resolved;
        END IF;
        INSERT INTO public.source_observation_provenances (job_key, collector_instance, collection_job_kind)
        VALUES (requested_job_key, requested_collector_instance, requested_collection_job_kind)
        ON CONFLICT (job_key, collector_instance, collection_job_kind) DO NOTHING
        RETURNING id INTO resolved;
        IF resolved IS NOT NULL THEN
            RETURN resolved;
        END IF;
    END LOOP;
    RAISE EXCEPTION 'source observation provenance could not be resolved' USING ERRCODE = '40001';
END
$$;

CREATE FUNCTION public.source_observation_retention_protected(requested_id bigint) RETURNS boolean
    LANGUAGE sql STABLE
    SET search_path TO 'pg_catalog'
    AS $$
    SELECT EXISTS (SELECT 1 FROM public.source_observation_retention_protected_ids(ARRAY[requested_id]))
$$;

CREATE FUNCTION public.source_observation_retention_protected_ids(requested_ids bigint[]) RETURNS TABLE(id bigint)
    LANGUAGE sql STABLE
    SET search_path TO 'pg_catalog'
    AS $$
    SELECT observation.id FROM public.source_observations AS observation
    WHERE observation.id = ANY(requested_ids) AND (
        EXISTS (SELECT 1 FROM public.source_observation_queue q WHERE q.observation_id = observation.id)
        OR EXISTS (SELECT 1 FROM public.youtube_live_reconciliation_heads h
                   WHERE h.end_candidate_observation_id = observation.id)
        OR EXISTS (SELECT 1 FROM public.youtube_collection_projection_generations g
                   WHERE g.generation = observation.projection_generation AND g.status IN ('CURRENT', 'STAGING'))
        OR EXISTS (SELECT 1 FROM public.youtube_collection_job_leases l
                   JOIN public.source_observation_provenances p ON p.id = observation.provenance_id
                   WHERE l.job_key = p.job_key AND l.slot_state = 'ACTIVE')
        OR EXISTS (SELECT 1 FROM public.youtube_live_pending_ends p
                   JOIN public.youtube_live_sessions s ON s.video_id = p.video_id
                   WHERE p.observation_id = observation.id AND s.status IN ('LIVE', 'UPCOMING'))
    )
    UNION
    SELECT head.observation_id FROM public.youtube_live_session_application_heads head
    JOIN public.youtube_live_sessions s ON s.video_id = head.video_id
    WHERE head.observation_id = ANY(requested_ids) AND s.status IN ('LIVE', 'UPCOMING')
$$;

CREATE FUNCTION public.store_youtube_live_review_receipt_facts() RETURNS trigger
    LANGUAGE plpgsql
    AS $$
BEGIN
    INSERT INTO public.youtube_live_review_receipt_facts (receipt_id,video_id,recorded_at,facts)
    VALUES (NEW.receipt_id,NEW.video_id,NEW.recorded_at,
            public.youtube_live_review_receipt_semantic_facts(NEW.original_snapshot));
    RETURN NULL;
END
$$;

CREATE FUNCTION public.youtube_collection_job_candidates(p_generation bigint, p_kinds text[], p_provider text, p_job_kind text, p_excluded text[], p_limit integer) RETURNS TABLE(is_current boolean, subject_key text, min_interval_ms bigint, max_interval_ms bigint, next_due_at timestamp with time zone)
    LANGUAGE sql STABLE
    SET search_path TO 'pg_catalog'
    SET plan_cache_mode TO 'force_generic_plan'
    AS $$
WITH target_bundles AS (
    SELECT target.subject_key,
           MIN(target.poll_interval_ms) AS min_interval_ms,
           MAX(target.poll_interval_ms) AS max_interval_ms,
           MAX(target.priority) AS max_priority,
           MIN(COALESCE(target.not_before, '-infinity'::timestamptz)) AS admitted_at
    FROM public.youtube_collection_targets AS target
    WHERE target.projection_generation = p_generation
      AND target.observation_kind = ANY(p_kinds)
      AND target.enabled = TRUE
    GROUP BY target.subject_key
), bundle_due AS (
    SELECT target.subject_key,
           target.min_interval_ms,
           target.max_interval_ms,
           target.max_priority,
           target.admitted_at,
           lease.job_key,
           CASE
             WHEN lease.job_key IS NULL THEN '-infinity'::timestamptz
             WHEN lease.slot_state = 'IDLE' THEN LEAST(
                 lease.next_due_at,
                 lease.scheduled_for + target.min_interval_ms * INTERVAL '1 millisecond'
             )
             WHEN lease.slot_state = 'DEFERRED' THEN lease.retry_not_before
             ELSE lease.lease_expires_at
           END AS effective_due_at
    FROM target_bundles AS target
    LEFT JOIN public.youtube_collection_job_leases AS lease
      ON lease.job_key = 'collector:' || p_provider || ':' || p_job_kind || ':' || target.subject_key
    WHERE ('collector:' || p_provider || ':' || p_job_kind || ':' || target.subject_key)
          <> ALL(p_excluded)
), hint AS (
    SELECT MIN(GREATEST(admitted_at, effective_due_at)) FILTER (
        WHERE GREATEST(admitted_at, effective_due_at) > statement_timestamp()
    ) AS next_due_at
    FROM bundle_due
), projection AS (
    SELECT EXISTS (
        SELECT 1
        FROM public.youtube_collection_projection_generations AS generation
        WHERE generation.generation = p_generation
          AND generation.status = 'CURRENT'
          AND generation.valid_until > statement_timestamp()
    ) AS is_current
)
SELECT projection.is_current,
       due.subject_key,
       due.min_interval_ms,
       due.max_interval_ms,
       CASE WHEN projection.is_current THEN hint.next_due_at END
FROM projection
CROSS JOIN hint
LEFT JOIN (
    SELECT due.subject_key,
           due.min_interval_ms,
           due.max_interval_ms,
           due.job_key,
           due.max_priority,
           due.effective_due_at
    FROM bundle_due AS due
    WHERE due.admitted_at <= statement_timestamp()
      AND due.effective_due_at <= statement_timestamp()
    ORDER BY CASE WHEN p_job_kind = 'youtubejs_video_live' THEN due.max_priority ELSE 0 END DESC,
             (due.job_key IS NOT NULL), due.max_priority DESC, due.effective_due_at ASC, due.subject_key ASC
    LIMIT p_limit + 1
) AS due ON projection.is_current;
$$;

CREATE FUNCTION public.youtube_collection_job_global_candidates(p_generation bigint, p_kinds text[], p_exact_subject boolean, p_subject_key text, p_job_key text, p_excluded text[]) RETURNS TABLE(is_current boolean, subject_key text, min_interval_ms bigint, max_interval_ms bigint, next_due_at timestamp with time zone)
    LANGUAGE sql STABLE
    SET search_path TO 'pg_catalog'
    SET plan_cache_mode TO 'force_generic_plan'
    AS $$
WITH target_bundle AS (
    SELECT COUNT(target.subject_key) AS target_count,
           MIN(target.poll_interval_ms) AS min_interval_ms,
           MAX(target.poll_interval_ms) AS max_interval_ms,
           MIN(COALESCE(target.not_before, '-infinity'::timestamptz)) AS admitted_at
    FROM public.youtube_collection_targets AS target
    WHERE target.projection_generation = p_generation
      AND target.observation_kind = ANY(p_kinds)
      AND target.enabled = TRUE
      AND (NOT p_exact_subject OR target.subject_key = p_subject_key)
), bundle_due AS (
    SELECT p_subject_key AS subject_key,
           target.min_interval_ms,
           target.max_interval_ms,
           GREATEST(target.admitted_at, CASE
             WHEN lease.job_key IS NULL THEN '-infinity'::timestamptz
             WHEN lease.slot_state = 'IDLE' THEN LEAST(
                 lease.next_due_at,
                 lease.scheduled_for + target.min_interval_ms * INTERVAL '1 millisecond'
             )
             WHEN lease.slot_state = 'DEFERRED' THEN lease.retry_not_before
             ELSE lease.lease_expires_at
           END) AS candidate_at
    FROM target_bundle AS target
    LEFT JOIN public.youtube_collection_job_leases AS lease ON lease.job_key = p_job_key
    WHERE target.target_count > 0
      AND p_job_key <> ALL(p_excluded)
), hint AS (
    SELECT MIN(candidate_at) FILTER (WHERE candidate_at > statement_timestamp()) AS next_due_at
    FROM bundle_due
), projection AS (
    SELECT EXISTS (
        SELECT 1
        FROM public.youtube_collection_projection_generations AS generation
        WHERE generation.generation = p_generation
          AND generation.status = 'CURRENT'
          AND generation.valid_until > statement_timestamp()
    ) AS is_current
)
SELECT projection.is_current,
       due.subject_key,
       due.min_interval_ms,
       due.max_interval_ms,
       CASE WHEN projection.is_current THEN hint.next_due_at END
FROM projection
CROSS JOIN hint
LEFT JOIN bundle_due AS due
  ON projection.is_current AND due.candidate_at <= statement_timestamp();
$$;

CREATE FUNCTION public.youtube_collection_membership_valid(requested_kinds text[], requested_exact_subject boolean, requested_subject_key text, requested_target_count integer, requested_generation bigint) RETURNS boolean
    LANGUAGE sql STABLE
    SET search_path TO 'pg_catalog'
    SET plan_cache_mode TO 'force_generic_plan'
    AS $$
    SELECT COALESCE(requested_target_count > 0, FALSE)
       AND COALESCE(cardinality(requested_kinds) > 0, FALSE)
       AND COALESCE(requested_generation > 0, FALSE)
       AND requested_exact_subject IS NOT NULL
       AND EXISTS (
           SELECT 1
           FROM public.youtube_collection_projection_generations AS projection
           CROSS JOIN LATERAL (
               SELECT count(target.subject_key) AS target_count,
                      count(target.subject_key) FILTER (
                          WHERE target.member_since_generation BETWEEN 1 AND requested_generation
                      ) AS member_count
               FROM public.youtube_collection_targets AS target
               WHERE target.projection_generation = projection.generation
                 AND target.observation_kind = ANY (requested_kinds)
                 AND target.enabled
                 AND (NOT requested_exact_subject OR target.subject_key = requested_subject_key)
           ) AS scope
           WHERE projection.status = 'CURRENT'
             AND projection.valid_until > statement_timestamp()
             AND scope.target_count = requested_target_count
             AND scope.member_count = requested_target_count
       )
$$;

CREATE FUNCTION public.youtube_live_review_current_facts(p_video_ids text[]) RETURNS TABLE(video_id text, facts jsonb, reviewable boolean)
    LANGUAGE sql STABLE
    AS $$
SELECT session.video_id,
       public.youtube_live_review_source_facts(
           session.video_id,session.channel_id,session.status,session.lifecycle_origin,
           session.title,session.topic_id,session.is_premiere,session.scheduled_start_time,
           session.started_at,session.ended_at,session.live_first_seen_at,head.video_id,
           head.status,head.last_upcoming_positive_at,head.last_upcoming_positive_seen_at,head.last_live_positive_at,
           head.last_live_positive_seen_at,head.last_end_evidence_at,head.last_complete_absence_at,head.last_absence_scheduled_for,
           head.first_absence_scheduled_for,head.second_absence_scheduled_for,head.consecutive_absence_slots,head.last_absence_observation_id,
           head.end_candidate_kind,head.end_candidate_observation_id,head.ended_at,head.end_reason,
           pending.video_id,pending.channel_id,pending.kind,pending.observation_id,
           pending.effective_at,pending.scheduled_for,pending.ended_at,pending.negative_eligible,
           pending.scope_covers,availability.availability),
       session.status = 'UPCOMING'
           AND (head.video_id IS NULL OR head.status = session.status)
           AND (session.lifecycle_origin <> 'observed' OR head.video_id IS NOT NULL)
           AND availability.video_id IS NOT NULL
           AND NOT COALESCE(GREATEST(head.last_upcoming_positive_at,head.last_live_positive_at)
               >= availability.effective_at,false)
FROM public.youtube_live_sessions session
LEFT JOIN public.youtube_live_reconciliation_heads head USING (video_id)
LEFT JOIN public.youtube_live_pending_ends pending USING (video_id)
LEFT JOIN public.youtube_video_availability availability USING (video_id)
WHERE session.video_id = ANY(p_video_ids);
$$;

CREATE FUNCTION public.youtube_live_review_current_receipt(p_video_id text) RETURNS TABLE(reviewed_at timestamp with time zone)
    LANGUAGE sql STABLE
    AS $$
SELECT max(receipt.reviewed_at)
FROM public.youtube_live_review_current_receipts(ARRAY[p_video_id]) receipt;
$$;

CREATE FUNCTION public.youtube_live_review_current_receipts(p_video_ids text[]) RETURNS TABLE(video_id text, reviewed_at timestamp with time zone)
    LANGUAGE sql STABLE
    AS $$
WITH receipts AS MATERIALIZED (
    SELECT receipt.video_id,receipt.recorded_at,receipt.facts
    FROM public.youtube_live_review_receipt_facts receipt
    WHERE receipt.video_id = ANY(p_video_ids)
), current_input AS MATERIALIZED (
    SELECT ARRAY(SELECT DISTINCT receipt.video_id FROM receipts receipt) AS video_ids
), current_facts AS MATERIALIZED (
    SELECT current.video_id, current.facts, current.reviewable
    FROM current_input input
    CROSS JOIN LATERAL public.youtube_live_review_current_facts(input.video_ids) current
)
SELECT current_facts.video_id,max(receipt.recorded_at)
FROM current_facts
JOIN receipts receipt ON receipt.video_id = current_facts.video_id AND receipt.facts = current_facts.facts
WHERE current_facts.reviewable
GROUP BY current_facts.video_id;
$$;

CREATE FUNCTION public.youtube_live_review_receipt_semantic_facts(p_snapshot jsonb) RETURNS jsonb
    LANGUAGE sql STABLE
    AS $$
WITH receipt_snapshot AS MATERIALIZED (
    SELECT CASE WHEN jsonb_typeof(p_snapshot->'head') = 'object'
                THEN jsonb_set(p_snapshot, '{head}',
                    (p_snapshot->'head') - 'ignored_absence_scheduled_for')
                ELSE p_snapshot
           END AS snapshot
)
SELECT public.youtube_live_review_semantic_facts(snapshot) FROM receipt_snapshot;
$$;

CREATE FUNCTION public.youtube_live_review_semantic_facts(p_snapshot jsonb) RETURNS jsonb
    LANGUAGE sql STABLE
    AS $$
    SELECT jsonb_build_object(
        'session', CASE WHEN jsonb_typeof(p_snapshot->'session') = 'object' THEN jsonb_build_object(
            'video_id', p_snapshot#>'{session,video_id}',
            'channel_id', p_snapshot#>'{session,channel_id}',
            'status', p_snapshot#>'{session,status}',
            'lifecycle_origin', p_snapshot#>'{session,lifecycle_origin}',
            'title', p_snapshot#>'{session,title}',
            'topic_id', p_snapshot#>'{session,topic_id}',
            'is_premiere', p_snapshot#>'{session,is_premiere}',
            'scheduled_start_time', extract(epoch FROM (p_snapshot#>>'{session,scheduled_start_time}')::timestamptz),
            'started_at', extract(epoch FROM (p_snapshot#>>'{session,started_at}')::timestamptz),
            'ended_at', extract(epoch FROM (p_snapshot#>>'{session,ended_at}')::timestamptz),
            'live_first_seen_at', extract(epoch FROM (p_snapshot#>>'{session,live_first_seen_at}')::timestamptz)) END,
        'head', CASE WHEN jsonb_typeof(p_snapshot->'head') = 'object' THEN jsonb_build_object(
            'status', p_snapshot#>'{head,status}',
            'last_upcoming_positive_at', extract(epoch FROM (p_snapshot#>>'{head,last_upcoming_positive_at}')::timestamptz),
            'last_upcoming_positive_seen_at', extract(epoch FROM (p_snapshot#>>'{head,last_upcoming_positive_seen_at}')::timestamptz),
            'last_live_positive_at', extract(epoch FROM (p_snapshot#>>'{head,last_live_positive_at}')::timestamptz),
            'last_live_positive_seen_at', extract(epoch FROM (p_snapshot#>>'{head,last_live_positive_seen_at}')::timestamptz),
            'last_end_evidence_at', extract(epoch FROM (p_snapshot#>>'{head,last_end_evidence_at}')::timestamptz),
            'last_complete_absence_at', extract(epoch FROM (p_snapshot#>>'{head,last_complete_absence_at}')::timestamptz),
            'last_absence_scheduled_for', extract(epoch FROM (p_snapshot#>>'{head,last_absence_scheduled_for}')::timestamptz),
            'first_absence_scheduled_for', extract(epoch FROM (p_snapshot#>>'{head,first_absence_scheduled_for}')::timestamptz),
            'second_absence_scheduled_for', extract(epoch FROM (p_snapshot#>>'{head,second_absence_scheduled_for}')::timestamptz),
            'consecutive_absence_slots', p_snapshot#>'{head,consecutive_absence_slots}',
            'last_absence_observation_id', p_snapshot#>'{head,last_absence_observation_id}',
            'end_candidate_kind', p_snapshot#>'{head,end_candidate_kind}',
            'end_candidate_observation_id', p_snapshot#>'{head,end_candidate_observation_id}',
            'ended_at', extract(epoch FROM (p_snapshot#>>'{head,ended_at}')::timestamptz),
            'end_reason', p_snapshot#>'{head,end_reason}') END,
        'pending', CASE WHEN jsonb_typeof(p_snapshot->'pending') = 'object' THEN jsonb_build_object(
            'channel_id', p_snapshot#>'{pending,channel_id}',
            'kind', p_snapshot#>'{pending,kind}',
            'observation_id', p_snapshot#>'{pending,observation_id}',
            'effective_at', extract(epoch FROM (p_snapshot#>>'{pending,effective_at}')::timestamptz),
            'scheduled_for', extract(epoch FROM (p_snapshot#>>'{pending,scheduled_for}')::timestamptz),
            'ended_at', extract(epoch FROM (p_snapshot#>>'{pending,ended_at}')::timestamptz),
            'negative_eligible', p_snapshot#>'{pending,negative_eligible}',
            'scope_covers', p_snapshot#>'{pending,scope_covers}') END,
        'availability', CASE jsonb_typeof(p_snapshot->'availability')
            WHEN 'object' THEN p_snapshot#>'{availability,availability}'
            WHEN 'string' THEN p_snapshot->'availability'
        END)
$$;

CREATE FUNCTION public.youtube_live_review_snapshot(p_video_id text) RETURNS TABLE(original_snapshot jsonb, snapshot_sha256 text, evidence_refs jsonb, reviewable boolean)
    LANGUAGE sql STABLE
    AS $$
    WITH facts AS (
        SELECT jsonb_build_object('session',to_jsonb(session),'head',to_jsonb(head),
                   'pending',to_jsonb(pending),'availability',to_jsonb(availability.*)) AS snapshot,
               jsonb_build_object('availability_observation_id',availability.observation_id,
                   'availability_evidence_sha256',availability.evidence_sha256,
                   'pending_observation_id',pending.observation_id) AS refs,
               CASE WHEN head.video_id IS NOT NULL THEN jsonb_build_object(
                   'count',cardinality(head.ignored_absence_scheduled_for),
                   'sha256',encode(sha256(convert_to(to_jsonb(head.ignored_absence_scheduled_for)::TEXT,'UTF8')),'hex'))
               END AS ignored_absence_summary,
               session.status = 'UPCOMING'
                   AND (head.video_id IS NULL OR head.status = session.status)
                   AND (session.lifecycle_origin <> 'observed' OR head.video_id IS NOT NULL)
                   AND availability.video_id IS NOT NULL
                   AND NOT COALESCE(GREATEST(head.last_upcoming_positive_at,head.last_live_positive_at)
                       >= availability.effective_at,false) AS reviewable
        FROM public.youtube_live_sessions session
        LEFT JOIN public.youtube_live_reconciliation_heads head USING (video_id)
        LEFT JOIN public.youtube_live_pending_ends pending USING (video_id)
        LEFT JOIN public.youtube_video_availability availability USING (video_id)
        WHERE session.video_id = p_video_id
    )
    SELECT CASE WHEN ignored_absence_summary IS NULL THEN snapshot
                ELSE jsonb_set(snapshot,'{head}',
                    ((snapshot->'head') - 'ignored_absence_scheduled_for')
                    || jsonb_build_object('ignored_absence_summary',ignored_absence_summary))
           END,
           encode(sha256(convert_to(snapshot::TEXT,'UTF8')),'hex'), refs,
           COALESCE(reviewable,false) FROM facts
$$;

CREATE FUNCTION public.youtube_live_review_source_facts(p_session_video_id text, p_session_channel_id text, p_session_status text, p_session_lifecycle_origin text, p_session_title text, p_session_topic_id text, p_session_is_premiere boolean, p_session_scheduled_start_time timestamp with time zone, p_session_started_at timestamp with time zone, p_session_ended_at timestamp with time zone, p_session_live_first_seen_at timestamp with time zone, p_head_video_id text, p_head_status text, p_head_last_upcoming_positive_at timestamp with time zone, p_head_last_upcoming_positive_seen_at timestamp with time zone, p_head_last_live_positive_at timestamp with time zone, p_head_last_live_positive_seen_at timestamp with time zone, p_head_last_end_evidence_at timestamp with time zone, p_head_last_complete_absence_at timestamp with time zone, p_head_last_absence_scheduled_for timestamp with time zone, p_head_first_absence_scheduled_for timestamp with time zone, p_head_second_absence_scheduled_for timestamp with time zone, p_head_consecutive_absence_slots smallint, p_head_last_absence_observation_id bigint, p_head_end_candidate_kind text, p_head_end_candidate_observation_id bigint, p_head_ended_at timestamp with time zone, p_head_end_reason text, p_pending_video_id text, p_pending_channel_id text, p_pending_kind text, p_pending_observation_id bigint, p_pending_effective_at timestamp with time zone, p_pending_scheduled_for timestamp with time zone, p_pending_ended_at timestamp with time zone, p_pending_negative_eligible boolean, p_pending_scope_covers boolean, p_availability_availability text) RETURNS jsonb
    LANGUAGE sql STABLE PARALLEL SAFE
    AS $$
SELECT jsonb_build_object(
    'session', jsonb_build_object(
        'video_id', p_session_video_id,
        'channel_id', p_session_channel_id,
        'status', p_session_status,
        'lifecycle_origin', p_session_lifecycle_origin,
        'title', p_session_title,
        'topic_id', p_session_topic_id,
        'is_premiere', p_session_is_premiere,
        'scheduled_start_time', extract(epoch FROM p_session_scheduled_start_time),
        'started_at', extract(epoch FROM p_session_started_at),
        'ended_at', extract(epoch FROM p_session_ended_at),
        'live_first_seen_at', extract(epoch FROM p_session_live_first_seen_at)),
    'head', CASE WHEN p_head_video_id IS NOT NULL THEN jsonb_build_object(
        'status', p_head_status,
        'last_upcoming_positive_at', extract(epoch FROM p_head_last_upcoming_positive_at),
        'last_upcoming_positive_seen_at', extract(epoch FROM p_head_last_upcoming_positive_seen_at),
        'last_live_positive_at', extract(epoch FROM p_head_last_live_positive_at),
        'last_live_positive_seen_at', extract(epoch FROM p_head_last_live_positive_seen_at),
        'last_end_evidence_at', extract(epoch FROM p_head_last_end_evidence_at),
        'last_complete_absence_at', extract(epoch FROM p_head_last_complete_absence_at),
        'last_absence_scheduled_for', extract(epoch FROM p_head_last_absence_scheduled_for),
        'first_absence_scheduled_for', extract(epoch FROM p_head_first_absence_scheduled_for),
        'second_absence_scheduled_for', extract(epoch FROM p_head_second_absence_scheduled_for),
        'consecutive_absence_slots', p_head_consecutive_absence_slots,
        'last_absence_observation_id', p_head_last_absence_observation_id,
        'end_candidate_kind', p_head_end_candidate_kind,
        'end_candidate_observation_id', p_head_end_candidate_observation_id,
        'ended_at', extract(epoch FROM p_head_ended_at),
        'end_reason', p_head_end_reason) END,
    'pending', CASE WHEN p_pending_video_id IS NOT NULL THEN jsonb_build_object(
        'channel_id', p_pending_channel_id,
        'kind', p_pending_kind,
        'observation_id', p_pending_observation_id,
        'effective_at', extract(epoch FROM p_pending_effective_at),
        'scheduled_for', extract(epoch FROM p_pending_scheduled_for),
        'ended_at', extract(epoch FROM p_pending_ended_at),
        'negative_eligible', p_pending_negative_eligible,
        'scope_covers', p_pending_scope_covers) END,
    'availability', p_availability_availability);
$$;

CREATE FUNCTION public.youtube_schedule_collabo_talent_names_valid(names text[]) RETURNS boolean
    LANGUAGE sql IMMUTABLE STRICT PARALLEL SAFE
    SET search_path TO 'pg_catalog'
    AS $$
    SELECT COALESCE(pg_catalog.array_ndims(names), 1) = 1
       AND COALESCE(pg_catalog.array_lower(names, 1), 1) = 1
       AND pg_catalog.cardinality(names) <= 32
       AND NOT EXISTS (
           SELECT 1
           FROM pg_catalog.unnest(names) AS name
           WHERE name IS NULL
              OR pg_catalog.octet_length(name) < 1
              OR pg_catalog.octet_length(name) > 256
       );
$$;


CREATE TABLE public.acl_rooms (
    id integer NOT NULL,
    room_id character varying(100) NOT NULL,
    list_type character varying(16) DEFAULT 'whitelist'::character varying NOT NULL,
    CONSTRAINT chk_acl_rooms_list_type_vocab CHECK (((list_type)::text = ANY (ARRAY[('whitelist'::character varying)::text, ('blacklist'::character varying)::text]))),
    CONSTRAINT chk_acl_rooms_room_id_chat_id CHECK (
CASE
    WHEN ((room_id)::text ~ '^(0|-?[1-9][0-9]{0,18})$'::text) THEN (((room_id)::numeric >= ('-9223372036854775808'::bigint)::numeric) AND ((room_id)::numeric <= ('9223372036854775807'::bigint)::numeric))
    ELSE false
END)
);

CREATE SEQUENCE public.acl_rooms_id_seq
    AS integer
    START WITH 1
    INCREMENT BY 1
    NO MINVALUE
    NO MAXVALUE
    CACHE 1;

ALTER SEQUENCE public.acl_rooms_id_seq OWNED BY public.acl_rooms.id;

CREATE TABLE public.acl_settings (
    id bigint NOT NULL,
    key character varying(64) NOT NULL,
    value text
);

CREATE SEQUENCE public.acl_settings_id_seq
    START WITH 1
    INCREMENT BY 1
    NO MINVALUE
    NO MAXVALUE
    CACHE 1;

ALTER SEQUENCE public.acl_settings_id_seq OWNED BY public.acl_settings.id;

CREATE TABLE public.alarm_dispatch_admin_actions (
    id bigint NOT NULL,
    delivery_id bigint,
    action text NOT NULL,
    operator_id text NOT NULL,
    reason text NOT NULL,
    from_status text DEFAULT ''::text NOT NULL,
    to_status text DEFAULT ''::text NOT NULL,
    duplicate_risk_ack boolean DEFAULT false NOT NULL,
    created_at timestamp with time zone DEFAULT now() NOT NULL,
    CONSTRAINT alarm_dispatch_admin_actions_action_check CHECK (((length(action) > 0) AND (length(action) <= 128))),
    CONSTRAINT alarm_dispatch_admin_actions_operator_check CHECK (((length(operator_id) > 0) AND (length(operator_id) <= 128))),
    CONSTRAINT alarm_dispatch_admin_actions_reason_check CHECK (((length(reason) > 0) AND (length(reason) <= 1024)))
);

CREATE SEQUENCE public.alarm_dispatch_admin_actions_id_seq
    START WITH 1
    INCREMENT BY 1
    NO MINVALUE
    NO MAXVALUE
    CACHE 1;

ALTER SEQUENCE public.alarm_dispatch_admin_actions_id_seq OWNED BY public.alarm_dispatch_admin_actions.id;

CREATE TABLE public.alarm_dispatch_closeout_receipts (
    receipt_id uuid NOT NULL,
    send_unit_id bigint NOT NULL,
    addressed_delivery_id bigint NOT NULL,
    target_ids bigint[] NOT NULL,
    target_revisions jsonb NOT NULL,
    status_metadata jsonb NOT NULL,
    original_sha256 text NOT NULL,
    operator_id text NOT NULL,
    reason text NOT NULL,
    disposition text DEFAULT 'closed_without_replay'::text NOT NULL,
    recorded_at timestamp with time zone DEFAULT clock_timestamp() NOT NULL,
    CONSTRAINT alarm_dispatch_closeout_receipts_digest_check CHECK ((original_sha256 ~ '^[0-9a-f]{64}$'::text)),
    CONSTRAINT alarm_dispatch_closeout_receipts_disposition_check CHECK ((disposition = 'closed_without_replay'::text)),
    CONSTRAINT alarm_dispatch_closeout_receipts_operator_check CHECK (((length(operator_id) >= 1) AND (length(operator_id) <= 128) AND (operator_id = btrim(operator_id)) AND (operator_id !~ '[[:cntrl:]]'::text))),
    CONSTRAINT alarm_dispatch_closeout_receipts_reason_check CHECK (((length(reason) >= 1) AND (length(reason) <= 1024) AND (reason = btrim(reason)) AND (reason !~ '[[:cntrl:]]'::text))),
    CONSTRAINT alarm_dispatch_closeout_receipts_targets_check CHECK (((cardinality(target_ids) >= 1) AND (cardinality(target_ids) <= 100) AND (jsonb_array_length(target_revisions) = cardinality(target_ids)) AND (jsonb_array_length(status_metadata) = cardinality(target_ids))))
);

CREATE TABLE public.alarm_dispatch_deliveries (
    id bigint NOT NULL,
    event_id bigint NOT NULL,
    room_id character varying(100) NOT NULL,
    dedupe_key text NOT NULL,
    claim_keys text[] DEFAULT ARRAY[]::text[] NOT NULL,
    delivery_context jsonb DEFAULT '{}'::jsonb NOT NULL,
    status text DEFAULT 'pending'::text NOT NULL,
    attempt_count integer DEFAULT 0 NOT NULL,
    next_attempt_at timestamp with time zone DEFAULT now() NOT NULL,
    locked_by text,
    locked_at timestamp with time zone,
    lock_expires_at timestamp with time zone,
    sending_started_at timestamp with time zone,
    sent_at timestamp with time zone,
    dlq_at timestamp with time zone,
    quarantined_at timestamp with time zone,
    cancelled_at timestamp with time zone,
    last_error_code text DEFAULT ''::text NOT NULL,
    last_error text DEFAULT ''::text NOT NULL,
    created_at timestamp with time zone DEFAULT now() NOT NULL,
    updated_at timestamp with time zone DEFAULT now() NOT NULL,
    dispatch_group_key text,
    send_unit_id bigint NOT NULL,
    CONSTRAINT alarm_dispatch_deliveries_attempt_check CHECK ((attempt_count >= 0)),
    CONSTRAINT alarm_dispatch_deliveries_dedupe_key_check CHECK (((length(dedupe_key) > 0) AND (length(dedupe_key) <= 768))),
    CONSTRAINT alarm_dispatch_deliveries_dispatch_group_key_check CHECK (((dispatch_group_key IS NULL) OR ((length(dispatch_group_key) > 0) AND (length(dispatch_group_key) <= 768)))),
    CONSTRAINT alarm_dispatch_deliveries_room_id_check CHECK (((length((room_id)::text) > 0) AND (length((room_id)::text) <= 100))),
    CONSTRAINT alarm_dispatch_deliveries_send_unit_pair_check CHECK (((dispatch_group_key IS NULL) = (send_unit_id IS NULL))),
    CONSTRAINT alarm_dispatch_deliveries_status_check CHECK ((status = ANY (ARRAY['pending'::text, 'retry'::text, 'leased'::text, 'sending'::text, 'sent'::text, 'dlq'::text, 'quarantined'::text, 'cancelled'::text]))),
    CONSTRAINT chk_alarm_dispatch_deliveries_last_error_size CHECK ((octet_length(last_error) <= 8192)),
    CONSTRAINT chk_alarm_dispatch_deliveries_state_shape CHECK ((((status <> 'leased'::text) OR ((locked_by IS NOT NULL) AND (locked_at IS NOT NULL) AND (lock_expires_at IS NOT NULL))) AND ((status <> 'sending'::text) OR ((locked_by IS NOT NULL) AND (locked_at IS NOT NULL) AND (lock_expires_at IS NOT NULL) AND (sending_started_at IS NOT NULL))) AND ((status <> 'sent'::text) OR (sent_at IS NOT NULL)) AND ((status <> 'dlq'::text) OR (dlq_at IS NOT NULL)) AND ((status <> 'quarantined'::text) OR (quarantined_at IS NOT NULL)) AND ((status <> 'cancelled'::text) OR (cancelled_at IS NOT NULL))))
)
WITH (autovacuum_vacuum_scale_factor='0.02', autovacuum_vacuum_threshold='50', autovacuum_analyze_scale_factor='0.02', autovacuum_analyze_threshold='50');

COMMENT ON COLUMN public.alarm_dispatch_deliveries.dispatch_group_key IS 'Canonical grouping boundary assigned before claim; NULL only for pre-migration rows.';

COMMENT ON COLUMN public.alarm_dispatch_deliveries.send_unit_id IS 'Persisted external-send identity; retries retain the same client_request_id through this unit.';

CREATE SEQUENCE public.alarm_dispatch_deliveries_id_seq
    START WITH 1
    INCREMENT BY 1
    NO MINVALUE
    NO MAXVALUE
    CACHE 1;

ALTER SEQUENCE public.alarm_dispatch_deliveries_id_seq OWNED BY public.alarm_dispatch_deliveries.id;

CREATE TABLE public.alarm_dispatch_event_collisions (
    id bigint NOT NULL,
    existing_event_id bigint,
    event_key text NOT NULL,
    existing_payload_hash character(64) NOT NULL,
    incoming_payload_hash character(64) NOT NULL,
    alarm_type public.alarm_type NOT NULL,
    channel_id character varying(64) DEFAULT ''::character varying NOT NULL,
    stream_id character varying(64) DEFAULT ''::character varying NOT NULL,
    category text DEFAULT ''::text NOT NULL,
    payload_schema_version smallint DEFAULT 1 NOT NULL,
    payload jsonb NOT NULL,
    status text DEFAULT 'detected'::text NOT NULL,
    last_error text DEFAULT 'event_key payload_hash conflict'::text NOT NULL,
    created_at timestamp with time zone DEFAULT now() NOT NULL,
    updated_at timestamp with time zone DEFAULT now() NOT NULL,
    CONSTRAINT alarm_dispatch_event_collisions_event_key_check CHECK (((length(event_key) > 0) AND (length(event_key) <= 512))),
    CONSTRAINT alarm_dispatch_event_collisions_existing_payload_hash_check CHECK ((existing_payload_hash ~ '^[0-9a-f]{64}$'::text)),
    CONSTRAINT alarm_dispatch_event_collisions_incoming_payload_hash_check CHECK ((incoming_payload_hash ~ '^[0-9a-f]{64}$'::text)),
    CONSTRAINT alarm_dispatch_event_collisions_payload_room_agnostic_check CHECK (((NOT (payload ? 'room_id'::text)) AND (NOT (payload ? 'roomId'::text)) AND (NOT (payload ? 'room'::text)) AND (NOT (payload ? 'users'::text)) AND (NOT ((payload -> 'notification'::text) ? 'room_id'::text)) AND (NOT ((payload -> 'notification'::text) ? 'roomId'::text)) AND (NOT ((payload -> 'notification'::text) ? 'room'::text)) AND (NOT ((payload -> 'notification'::text) ? 'users'::text)))),
    CONSTRAINT alarm_dispatch_event_collisions_status_check CHECK ((status = ANY (ARRAY['detected'::text, 'acknowledged'::text, 'resolved'::text])))
);

CREATE SEQUENCE public.alarm_dispatch_event_collisions_id_seq
    START WITH 1
    INCREMENT BY 1
    NO MINVALUE
    NO MAXVALUE
    CACHE 1;

ALTER SEQUENCE public.alarm_dispatch_event_collisions_id_seq OWNED BY public.alarm_dispatch_event_collisions.id;

CREATE TABLE public.alarm_dispatch_events (
    id bigint NOT NULL,
    event_key text NOT NULL,
    payload_hash character(64) NOT NULL,
    alarm_type public.alarm_type NOT NULL,
    channel_id character varying(64) DEFAULT ''::character varying NOT NULL,
    stream_id character varying(64) DEFAULT ''::character varying NOT NULL,
    category text DEFAULT ''::text NOT NULL,
    payload_schema_version smallint DEFAULT 1 NOT NULL,
    payload jsonb NOT NULL,
    created_at timestamp with time zone DEFAULT now() NOT NULL,
    updated_at timestamp with time zone DEFAULT now() NOT NULL,
    CONSTRAINT alarm_dispatch_events_event_key_check CHECK (((length(event_key) > 0) AND (length(event_key) <= 512))),
    CONSTRAINT alarm_dispatch_events_payload_hash_check CHECK ((payload_hash ~ '^[0-9a-f]{64}$'::text)),
    CONSTRAINT alarm_dispatch_events_payload_notification_room_agnostic_check CHECK (((NOT (payload ? 'room_id'::text)) AND (NOT (payload ? 'roomId'::text)) AND (NOT (payload ? 'room'::text)) AND (NOT (payload ? 'users'::text)) AND (NOT ((payload -> 'notification'::text) ? 'room_id'::text)) AND (NOT ((payload -> 'notification'::text) ? 'roomId'::text)) AND (NOT ((payload -> 'notification'::text) ? 'room'::text)) AND (NOT ((payload -> 'notification'::text) ? 'users'::text))))
);
ALTER TABLE ONLY public.alarm_dispatch_events ALTER COLUMN payload SET COMPRESSION lz4;

CREATE SEQUENCE public.alarm_dispatch_events_id_seq
    START WITH 1
    INCREMENT BY 1
    NO MINVALUE
    NO MAXVALUE
    CACHE 1;

ALTER SEQUENCE public.alarm_dispatch_events_id_seq OWNED BY public.alarm_dispatch_events.id;

CREATE TABLE public.alarm_dispatch_send_units (
    id bigint NOT NULL,
    unit_key character(64) NOT NULL,
    dispatch_group_key text NOT NULL,
    room_id character varying(100) NOT NULL,
    client_request_id text NOT NULL,
    created_at timestamp with time zone DEFAULT now() NOT NULL,
    request_body text,
    request_route text,
    request_body_hash text,
    request_delivery_ids bigint[],
    base_client_request_id text,
    request_generation integer DEFAULT 0 NOT NULL,
    handoff_request_id text,
    handoff_next_check_at timestamp with time zone,
    handoff_checked_at timestamp with time zone,
    CONSTRAINT alarm_dispatch_send_units_client_request_id_check CHECK ((client_request_id ~ '^[A-Za-z0-9._:-]{8,160}$'::text)),
    CONSTRAINT alarm_dispatch_send_units_group_key_check CHECK (((length(dispatch_group_key) > 0) AND (length(dispatch_group_key) <= 768))),
    CONSTRAINT alarm_dispatch_send_units_room_id_check CHECK (((length((room_id)::text) > 0) AND (length((room_id)::text) <= 100))),
    CONSTRAINT alarm_dispatch_send_units_unit_key_check CHECK ((unit_key ~ '^[0-9a-f]{64}$'::text)),
    CONSTRAINT chk_alarm_send_request_shape CHECK (((request_generation >= 0) AND (request_generation <= 2) AND (((request_body IS NULL) AND (request_route IS NULL) AND (request_body_hash IS NULL) AND (request_delivery_ids IS NULL) AND (base_client_request_id IS NULL) AND (request_generation = 0)) OR ((request_body IS NOT NULL) AND (request_route IS NOT NULL) AND (request_route = ANY (ARRAY['text'::text, 'richtext'::text, 'kakaocard'::text])) AND (request_body_hash IS NOT NULL) AND (request_body_hash ~ '^[0-9a-f]{64}$'::text) AND (request_delivery_ids IS NOT NULL) AND (cardinality(request_delivery_ids) >= 1) AND (cardinality(request_delivery_ids) <= 10) AND (base_client_request_id IS NOT NULL) AND (base_client_request_id ~ '^[A-Za-z0-9._:-]{8,160}$'::text))))),
    CONSTRAINT chk_alarm_send_unit_handoff_shape CHECK ((((handoff_request_id IS NULL) OR ((length(handoff_request_id) >= 1) AND (length(handoff_request_id) <= 256))) AND ((handoff_request_id IS NULL) OR (request_body_hash IS NOT NULL)) AND ((handoff_next_check_at IS NULL) OR ((handoff_request_id IS NOT NULL) AND (handoff_checked_at IS NULL))) AND ((handoff_checked_at IS NULL) OR (handoff_request_id IS NOT NULL))))
);

COMMENT ON TABLE public.alarm_dispatch_send_units IS 'Immutable alarm dispatch send identity shared by all deliveries in one external request.';

CREATE SEQUENCE public.alarm_dispatch_send_units_id_seq
    START WITH 1
    INCREMENT BY 1
    NO MINVALUE
    NO MAXVALUE
    CACHE 1;

ALTER SEQUENCE public.alarm_dispatch_send_units_id_seq OWNED BY public.alarm_dispatch_send_units.id;

CREATE TABLE public.alarm_room_display_names (
    room_id character varying(100) NOT NULL,
    display_name character varying(255) NOT NULL,
    updated_at timestamp with time zone DEFAULT now() NOT NULL,
    CONSTRAINT chk_alarm_room_display_names_display_name_nonblank CHECK ((btrim((display_name)::text) <> ''::text))
);

CREATE TABLE public.alarm_upcoming_candidates (
    dedupe_key text NOT NULL,
    event_key text NOT NULL,
    payload_hash text NOT NULL,
    channel_id character varying(64) NOT NULL,
    stream_id text NOT NULL,
    room_id character varying(100) NOT NULL,
    scheduled_at timestamp with time zone NOT NULL,
    notification jsonb NOT NULL,
    selected_at timestamp with time zone NOT NULL,
    checked_at timestamp with time zone NOT NULL,
    terminal_at timestamp with time zone,
    outcome text DEFAULT 'pending'::text NOT NULL,
    CONSTRAINT chk_alarm_upcoming_candidates_outcome_vocab CHECK ((outcome = ANY (ARRAY['pending'::text, 'accepted'::text, 'rejected_collision'::text, 'rejected_terminal'::text, 'expired'::text, 'schedule_changed'::text, 'stream_ended'::text, 'subscription_removed'::text]))),
    CONSTRAINT chk_alarm_upcoming_candidates_terminal CHECK (((outcome = 'pending'::text) = (terminal_at IS NULL)))
);
ALTER TABLE ONLY public.alarm_upcoming_candidates ALTER COLUMN notification SET COMPRESSION lz4;

CREATE TABLE public.alarms (
    id integer NOT NULL,
    room_id character varying(100) NOT NULL,
    user_id character varying(64) NOT NULL,
    channel_id character varying(64) NOT NULL,
    room_name character varying(255),
    user_name character varying(200),
    created_at timestamp with time zone DEFAULT now(),
    alarm_types public.alarm_type[] DEFAULT ARRAY['LIVE'::public.alarm_type] NOT NULL,
    host_id text DEFAULT ''::text NOT NULL,
    room_name_updated_at timestamp with time zone DEFAULT now() NOT NULL,
    CONSTRAINT chk_alarms_alarm_types_nonempty CHECK ((cardinality(alarm_types) >= 1)),
    CONSTRAINT chk_alarms_host_id_vocab CHECK (((host_id = ''::text) OR (((channel_id)::text = 'UC3OH5FKQ3qtl4uRme_vZTgA'::text) AND (host_id = ANY (ARRAY['kiyosumi-lyra'::text, 'reimei-mira'::text, 'yoinagi-neon'::text])))))
);

CREATE SEQUENCE public.alarms_id_seq
    AS integer
    START WITH 1
    INCREMENT BY 1
    NO MINVALUE
    NO MAXVALUE
    CACHE 1;

ALTER SEQUENCE public.alarms_id_seq OWNED BY public.alarms.id;

CREATE TABLE public.event_grade_borders (
    region text NOT NULL,
    event_id character varying(96) NOT NULL,
    chapter_id character varying(96) NOT NULL,
    board_kind text NOT NULL,
    rank integer NOT NULL,
    score bigint NOT NULL,
    started_at timestamp with time zone NOT NULL,
    observed_at timestamp with time zone NOT NULL,
    is_final boolean NOT NULL,
    CONSTRAINT event_grade_borders_board_kind_check CHECK ((board_kind = 'marathon_score'::text)),
    CONSTRAINT event_grade_borders_rank_check CHECK ((rank > 0)),
    CONSTRAINT event_grade_borders_score_check CHECK ((score >= 0))
);

CREATE TABLE public.event_grade_catalogs (
    region text NOT NULL,
    observed_at timestamp with time zone NOT NULL,
    CONSTRAINT event_grade_catalogs_region_check CHECK ((region = ANY (ARRAY['jp'::text, 'us'::text, 'as'::text])))
);

CREATE TABLE public.event_grade_chapters (
    region text NOT NULL,
    event_id character varying(96) NOT NULL,
    chapter_id character varying(96) NOT NULL,
    event_type text NOT NULL,
    starts_at timestamp with time zone NOT NULL,
    ends_at timestamp with time zone NOT NULL,
    event_ends_at timestamp with time zone NOT NULL,
    reveals_at timestamp with time zone NOT NULL,
    observed_at timestamp with time zone NOT NULL,
    binding_conflicted boolean DEFAULT false NOT NULL,
    CONSTRAINT event_grade_chapters_chapter_id_check CHECK (((chapter_id)::text ~ '^[A-Za-z0-9_-]+$'::text)),
    CONSTRAINT event_grade_chapters_check CHECK (((starts_at < ends_at) AND (ends_at <= event_ends_at) AND (ends_at <= reveals_at))),
    CONSTRAINT event_grade_chapters_event_id_check CHECK (((event_id)::text ~ '^[A-Za-z0-9_-]+$'::text)),
    CONSTRAINT event_grade_chapters_event_type_check CHECK ((event_type = ANY (ARRAY['normal'::text, 'relay'::text])))
);

CREATE TABLE public.event_grade_collection_leases (
    job_key text NOT NULL,
    region text NOT NULL,
    kind text NOT NULL,
    event_id character varying(96),
    chapter_id character varying(96),
    fence_epoch bigint DEFAULT 0 NOT NULL,
    owner_instance text,
    claimed_at timestamp with time zone,
    lease_expires_at timestamp with time zone,
    catalog_interrupted boolean DEFAULT false NOT NULL,
    last_completed_at timestamp with time zone,
    CONSTRAINT event_grade_collection_leases_check CHECK (((kind = 'catalog'::text) = ((event_id IS NULL) AND (chapter_id IS NULL)))),
    CONSTRAINT event_grade_collection_leases_check1 CHECK ((((owner_instance IS NULL) = (lease_expires_at IS NULL)) AND ((owner_instance IS NULL) = (claimed_at IS NULL)))),
    CONSTRAINT event_grade_collection_leases_fence_epoch_check CHECK ((fence_epoch >= 0)),
    CONSTRAINT event_grade_collection_leases_job_key_check CHECK (((length(job_key) >= 1) AND (length(job_key) <= 256))),
    CONSTRAINT event_grade_collection_leases_kind_check CHECK ((kind = ANY (ARRAY['catalog'::text, 'cutoff'::text]))),
    CONSTRAINT event_grade_collection_leases_owner_instance_check CHECK (((owner_instance IS NULL) OR ((length(owner_instance) >= 1) AND (length(owner_instance) <= 128))))
);

CREATE TABLE public.event_grade_consumer_offsets (
    region text NOT NULL,
    applied_seq bigint DEFAULT 0 NOT NULL,
    CONSTRAINT event_grade_consumer_offsets_applied_seq_check CHECK ((applied_seq >= 0))
);

CREATE TABLE public.event_grade_observations (
    region text NOT NULL,
    seq bigint NOT NULL,
    schema_version smallint NOT NULL,
    kind text NOT NULL,
    job_key text NOT NULL,
    scheduled_for timestamp with time zone NOT NULL,
    owner_instance text NOT NULL,
    fence_epoch bigint NOT NULL,
    target_generation bigint,
    started_at timestamp with time zone NOT NULL,
    observed_at timestamp with time zone NOT NULL,
    published_at timestamp with time zone NOT NULL,
    payload jsonb NOT NULL,
    CONSTRAINT event_grade_observations_check CHECK (((started_at <= observed_at) AND (observed_at <= published_at))),
    CONSTRAINT event_grade_observations_check1 CHECK (((kind = 'cutoff'::text) OR (target_generation IS NULL))),
    CONSTRAINT event_grade_observations_fence_epoch_check CHECK ((fence_epoch > 0)),
    CONSTRAINT event_grade_observations_kind_check CHECK ((kind = ANY (ARRAY['catalog'::text, 'cutoff'::text]))),
    CONSTRAINT event_grade_observations_payload_check CHECK (((jsonb_typeof(payload) = 'object'::text) AND (octet_length((payload)::text) <= 65536))),
    CONSTRAINT event_grade_observations_schema_version_check CHECK ((schema_version = 1)),
    CONSTRAINT event_grade_observations_seq_check CHECK ((seq > 0))
);

CREATE TABLE public.event_grade_regions (
    region text NOT NULL,
    published_seq bigint DEFAULT 0 NOT NULL,
    catalog_observed_at timestamp with time zone,
    catalog_attempt_started_at timestamp with time zone,
    CONSTRAINT event_grade_regions_published_seq_check CHECK ((published_seq >= 0)),
    CONSTRAINT event_grade_regions_region_check CHECK ((region = ANY (ARRAY['jp'::text, 'us'::text, 'as'::text])))
);

CREATE TABLE public.event_grade_requests (
    id bigint NOT NULL,
    room_id character varying(100) NOT NULL,
    user_id character varying(100) NOT NULL,
    region text NOT NULL,
    event_id character varying(96) NOT NULL,
    chapter_id character varying(96) NOT NULL,
    board_kind text NOT NULL,
    score bigint NOT NULL,
    outcome text,
    published_at timestamp with time zone,
    dispatch_rejection text,
    CONSTRAINT event_grade_requests_board_kind_check CHECK ((board_kind = 'marathon_score'::text)),
    CONSTRAINT event_grade_requests_check CHECK (((published_at IS NULL) OR (outcome IS NOT NULL))),
    CONSTRAINT event_grade_requests_check1 CHECK (((dispatch_rejection IS NULL) OR ((outcome IS NOT NULL) AND (published_at IS NULL)))),
    CONSTRAINT event_grade_requests_dispatch_rejection_check CHECK ((dispatch_rejection = ANY (ARRAY['rejected_collision'::text, 'rejected_terminal'::text]))),
    CONSTRAINT event_grade_requests_outcome_check CHECK (((outcome = ANY (ARRAY['outside'::text, 'boundary'::text, 'unavailable'::text])) OR (outcome ~ '^top[1-9][0-9]{0,9}$'::text))),
    CONSTRAINT event_grade_requests_score_check CHECK ((score > 0))
);

ALTER TABLE public.event_grade_requests ALTER COLUMN id ADD GENERATED ALWAYS AS IDENTITY (
    SEQUENCE NAME public.event_grade_requests_id_seq
    START WITH 1
    INCREMENT BY 1
    NO MINVALUE
    NO MAXVALUE
    CACHE 1
);

CREATE TABLE public.kakao_room_delivery_pauses (
    room_id character varying(100) NOT NULL,
    reason text NOT NULL,
    paused_at timestamp with time zone NOT NULL,
    CONSTRAINT kakao_room_delivery_pauses_reason_check CHECK ((reason = 'room_not_joined'::text)),
    CONSTRAINT kakao_room_delivery_pauses_room_id_check CHECK ((length((room_id)::text) > 0))
);

CREATE TABLE public.kakao_rooms (
    room_id character varying(100) NOT NULL,
    room_type character varying(64) DEFAULT ''::character varying NOT NULL,
    room_link_id character varying(128) DEFAULT ''::character varying NOT NULL,
    updated_at timestamp with time zone DEFAULT now() NOT NULL,
    CONSTRAINT kakao_rooms_room_id_len CHECK (((length((room_id)::text) > 0) AND (length((room_id)::text) <= 100))),
    CONSTRAINT kakao_rooms_room_link_id_len CHECK ((length((room_link_id)::text) <= 128)),
    CONSTRAINT kakao_rooms_room_type_len CHECK ((length((room_type)::text) <= 64))
);

CREATE TABLE public.member_schedule_card_templates (
    member_id integer NOT NULL,
    template text NOT NULL,
    CONSTRAINT member_schedule_card_templates_template_check CHECK ((template = ANY (ARRAY['classic'::text, 'orbit'::text])))
);

CREATE TABLE public.members (
    id integer NOT NULL,
    slug character varying(100) NOT NULL,
    channel_id character varying(64),
    english_name character varying(200) NOT NULL,
    japanese_name character varying(200),
    korean_name character varying(200),
    status text DEFAULT 'active'::character varying NOT NULL,
    is_graduated boolean DEFAULT false NOT NULL,
    aliases jsonb DEFAULT '{"ja": [], "ko": []}'::jsonb NOT NULL,
    photo text,
    photo_updated_at timestamp with time zone,
    org character varying(50) NOT NULL,
    suborg character varying(100),
    sync_source character varying(20) NOT NULL,
    chzzk_channel_id character varying(32),
    twitch_user_id character varying(50),
    short_korean_name character varying(64),
    birthday date,
    debut_date date,
    units text[] DEFAULT '{}'::text[] NOT NULL,
    official_link text,
    CONSTRAINT chk_members_aliases_shape CHECK (((jsonb_typeof(aliases) = 'object'::text) AND (aliases ? 'ko'::text) AND (aliases ? 'ja'::text) AND (jsonb_typeof((aliases -> 'ko'::text)) = 'array'::text) AND (jsonb_typeof((aliases -> 'ja'::text)) = 'array'::text))),
    CONSTRAINT chk_members_graduated_sync CHECK ((is_graduated = (status = 'graduated'::text))),
    CONSTRAINT chk_members_status_vocab CHECK ((status = ANY (ARRAY[('active'::character varying)::text, ('graduated'::character varying)::text])))
);

COMMENT ON COLUMN public.members.units IS '기수·유닛 표시명. 복수 소속을 보존하며 빈 배열은 미등록이다.';

COMMENT ON COLUMN public.members.official_link IS '확인된 공식 멤버 페이지 URL. 없으면 NULL이다.';

CREATE SEQUENCE public.members_id_seq
    AS integer
    START WITH 1
    INCREMENT BY 1
    NO MINVALUE
    NO MAXVALUE
    CACHE 1;

ALTER SEQUENCE public.members_id_seq OWNED BY public.members.id;

CREATE TABLE public.message_strings (
    id bigint NOT NULL,
    namespace character varying(32) NOT NULL,
    key character varying(64) NOT NULL,
    value text NOT NULL,
    created_at timestamp with time zone DEFAULT now() NOT NULL,
    updated_at timestamp with time zone DEFAULT now() NOT NULL
);

CREATE SEQUENCE public.message_strings_id_seq
    START WITH 1
    INCREMENT BY 1
    NO MINVALUE
    NO MAXVALUE
    CACHE 1;

ALTER SEQUENCE public.message_strings_id_seq OWNED BY public.message_strings.id;

CREATE TABLE public.notification_template_revisions (
    id bigint NOT NULL,
    template_id bigint NOT NULL,
    body text NOT NULL,
    created_at timestamp with time zone DEFAULT now() NOT NULL
);

CREATE SEQUENCE public.notification_template_revisions_id_seq
    START WITH 1
    INCREMENT BY 1
    NO MINVALUE
    NO MAXVALUE
    CACHE 1;

ALTER SEQUENCE public.notification_template_revisions_id_seq OWNED BY public.notification_template_revisions.id;

CREATE TABLE public.notification_templates (
    id bigint NOT NULL,
    template_key character varying(50) NOT NULL,
    channel_id character varying(64),
    body text NOT NULL,
    created_at timestamp with time zone DEFAULT now() NOT NULL,
    updated_at timestamp with time zone DEFAULT now() NOT NULL,
    row_version bigint DEFAULT 1 NOT NULL,
    format_variant text DEFAULT 'plain'::text NOT NULL,
    CONSTRAINT notification_templates_format_variant_check CHECK ((format_variant = ANY (ARRAY['plain'::text, 'richtext'::text])))
);

CREATE SEQUENCE public.notification_templates_id_seq
    START WITH 1
    INCREMENT BY 1
    NO MINVALUE
    NO MAXVALUE
    CACHE 1;

ALTER SEQUENCE public.notification_templates_id_seq OWNED BY public.notification_templates.id;

CREATE TABLE public.observation_contract_generations (
    provider text NOT NULL,
    observation_kind text NOT NULL,
    current_schema_version smallint CONSTRAINT observation_contract_generation_current_schema_version_not_null NOT NULL,
    current_generation bigint NOT NULL,
    updated_by text NOT NULL,
    updated_at timestamp with time zone DEFAULT now() NOT NULL,
    provider_id smallint NOT NULL,
    observation_kind_id smallint NOT NULL,
    CONSTRAINT chk_observation_contract_kind_vocab CHECK ((observation_kind = ANY (ARRAY['community_page'::text, 'video_list'::text, 'shorts_list'::text, 'live_snapshot'::text, 'channel_profile'::text, 'channel_photo'::text, 'schedule_snapshot'::text, 'channel_live_check'::text, 'video_live_check'::text]))),
    CONSTRAINT chk_observation_contract_provider_vocab CHECK ((provider = ANY (ARRAY['holodex'::text, 'youtubejs'::text, 'hololive_official'::text]))),
    CONSTRAINT chk_observation_contract_updated_by CHECK (((length(updated_by) >= 1) AND (length(updated_by) <= 128))),
    CONSTRAINT observation_contract_generations_current_generation_check CHECK ((current_generation > 0)),
    CONSTRAINT observation_contract_generations_current_schema_version_check CHECK ((current_schema_version > 0))
);

COMMENT ON TABLE public.observation_contract_generations IS 'Current publish contract fence for each provider and observation kind.';

CREATE TABLE public.schedule_poster_changes (
    post_id bigint NOT NULL,
    item smallint NOT NULL,
    kind text NOT NULL,
    reason text DEFAULT ''::text NOT NULL,
    slot smallint,
    target_post_id bigint,
    target_item smallint,
    day date,
    start_time text,
    status text,
    source_text text DEFAULT ''::text NOT NULL,
    title_ko text,
    with_ko text[] DEFAULT '{}'::text[] NOT NULL,
    place_ko text DEFAULT ''::text NOT NULL,
    tags_ko text[] DEFAULT '{}'::text[] NOT NULL,
    note_ko text DEFAULT ''::text NOT NULL,
    terms jsonb DEFAULT '[]'::jsonb NOT NULL,
    doubt_ko text DEFAULT ''::text NOT NULL,
    warnings text[] DEFAULT '{}'::text[] NOT NULL,
    created_at timestamp with time zone DEFAULT now() NOT NULL,
    edited_at timestamp with time zone,
    channel_id character varying(64) NOT NULL,
    CONSTRAINT chk_schedule_poster_changes_item CHECK (((item >= 1) AND (item <= 20))),
    CONSTRAINT chk_schedule_poster_changes_kind_vocab CHECK ((kind = ANY (ARRAY['same'::text, 'time_changed'::text, 'confirmed'::text, 'tentative'::text, 'cancelled'::text, 'off'::text, 'added'::text, 'moved'::text, 'moved_out'::text, 'content_changed'::text, 'rejected'::text]))),
    CONSTRAINT chk_schedule_poster_changes_lists CHECK (((cardinality(with_ko) <= 40) AND (cardinality(tags_ko) <= 40) AND (cardinality(warnings) <= 40) AND (jsonb_typeof(terms) = 'array'::text))),
    CONSTRAINT chk_schedule_poster_changes_reason CHECK ((((kind = 'rejected'::text) = (reason <> ''::text)) AND (char_length(reason) <= 40))),
    CONSTRAINT chk_schedule_poster_changes_rejected CHECK (((kind <> 'rejected'::text) OR ((target_post_id IS NULL) AND (source_text = ''::text) AND (cardinality(with_ko) = 0) AND (place_ko = ''::text) AND (cardinality(tags_ko) = 0) AND (note_ko = ''::text) AND (terms = '[]'::jsonb) AND (doubt_ko = ''::text) AND (cardinality(warnings) = 0)))),
    CONSTRAINT chk_schedule_poster_changes_target CHECK ((((slot IS NULL) OR ((slot >= 1) AND (slot <= 100))) AND ((target_post_id IS NULL) = (target_item IS NULL)) AND ((target_post_id IS NULL) OR (target_post_id > 0)) AND ((target_item IS NULL) OR ((target_item >= 1) AND (target_item <= 20))) AND ((slot IS NULL) OR (target_post_id IS NULL)) AND ((kind = ANY (ARRAY['same'::text, 'rejected'::text, 'added'::text])) OR (slot IS NOT NULL) OR (target_post_id IS NOT NULL)))),
    CONSTRAINT chk_schedule_poster_changes_text CHECK (((char_length(source_text) <= 500) AND ((title_ko IS NULL) OR ((char_length(title_ko) >= 1) AND (char_length(title_ko) <= 1000))) AND (char_length(place_ko) <= 1000) AND (char_length(note_ko) <= 1000) AND (char_length(doubt_ko) <= 1000))),
    CONSTRAINT chk_schedule_poster_changes_values CHECK ((((kind <> 'rejected'::text) OR ((day IS NULL) AND (start_time IS NULL) AND (status IS NULL) AND (title_ko IS NULL))) AND ((kind <> 'same'::text) OR ((title_ko IS NULL) AND (cardinality(with_ko) = 0) AND (place_ko = ''::text) AND (cardinality(tags_ko) = 0) AND (note_ko = ''::text))) AND ((kind <> ALL (ARRAY['moved'::text, 'moved_out'::text])) OR (day IS NOT NULL)) AND ((kind <> 'added'::text) OR (slot IS NOT NULL) OR (target_post_id IS NOT NULL) OR ((day IS NOT NULL) AND (start_time IS NOT NULL) AND (status IS NOT NULL))) AND ((start_time IS NULL) OR (start_time = ''::text) OR (start_time ~ '^([01]?[0-9]|2[0-9]):[0-5][0-9]$'::text)) AND ((status IS NULL) OR (status = ANY (ARRAY['planned'::text, 'tentative'::text, 'cancelled'::text, 'off'::text])))))
);

CREATE TABLE public.schedule_poster_notices (
    id bigint NOT NULL,
    kind text NOT NULL,
    poster_id bigint NOT NULL,
    channel_id character varying(64) NOT NULL,
    post_id bigint,
    status text DEFAULT 'pending'::text NOT NULL,
    rooms integer,
    lease_until timestamp with time zone,
    created_at timestamp with time zone DEFAULT now() NOT NULL,
    settled_at timestamp with time zone,
    CONSTRAINT schedule_poster_notices_channel_id_check CHECK ((length((channel_id)::text) > 0)),
    CONSTRAINT schedule_poster_notices_check CHECK (((kind = 'changed'::text) = (post_id IS NOT NULL))),
    CONSTRAINT schedule_poster_notices_check1 CHECK (((status = 'pending'::text) = (settled_at IS NULL))),
    CONSTRAINT schedule_poster_notices_check2 CHECK (((status = 'sent'::text) OR (rooms IS NULL))),
    CONSTRAINT schedule_poster_notices_kind_check CHECK ((kind = ANY (ARRAY['published'::text, 'changed'::text]))),
    CONSTRAINT schedule_poster_notices_post_id_check CHECK ((post_id > 0)),
    CONSTRAINT schedule_poster_notices_rooms_check CHECK ((rooms >= 0)),
    CONSTRAINT schedule_poster_notices_status_check CHECK ((status = ANY (ARRAY['pending'::text, 'sent'::text, 'skipped'::text, 'baseline'::text])))
);

ALTER TABLE public.schedule_poster_notices ALTER COLUMN id ADD GENERATED ALWAYS AS IDENTITY (
    SEQUENCE NAME public.schedule_poster_notices_id_seq
    START WITH 1
    INCREMENT BY 1
    NO MINVALUE
    NO MAXVALUE
    CACHE 1
);

CREATE TABLE public.schedule_poster_posts (
    post_id bigint NOT NULL,
    channel_id character varying(64) NOT NULL,
    posted_at timestamp with time zone NOT NULL,
    body text NOT NULL,
    status text DEFAULT 'unjudged'::text NOT NULL,
    reason text DEFAULT ''::text NOT NULL,
    schedule_info real,
    kind text,
    matched_poster_id bigint,
    matched_rows_at timestamp with time zone,
    created_at timestamp with time zone DEFAULT now() NOT NULL,
    CONSTRAINT chk_schedule_poster_posts_answer CHECK ((((schedule_info IS NULL) = (kind IS NULL)) AND ((schedule_info IS NULL) OR ((schedule_info >= (0)::double precision) AND (schedule_info <= (1)::double precision))) AND ((status <> ALL (ARRAY['not_relevant'::text, 'relevant'::text, 'matched'::text, 'match_failed'::text, 'revoked'::text])) OR (kind IS NOT NULL)) AND ((status <> 'unjudged'::text) OR (kind IS NULL)))),
    CONSTRAINT chk_schedule_poster_posts_body CHECK (((char_length(body) >= 1) AND (char_length(body) <= 4000))),
    CONSTRAINT chk_schedule_poster_posts_id_positive CHECK ((post_id > 0)),
    CONSTRAINT chk_schedule_poster_posts_kind_vocab CHECK (((kind IS NULL) OR (kind = ANY (ARRAY['announce'::text, 'change'::text, 'cancel'::text, 'weekly'::text, 'other'::text])))),
    CONSTRAINT chk_schedule_poster_posts_match CHECK ((((matched_poster_id IS NULL) = (matched_rows_at IS NULL)) AND ((status = ANY (ARRAY['matched'::text, 'match_failed'::text])) = (matched_poster_id IS NOT NULL)))),
    CONSTRAINT chk_schedule_poster_posts_reason CHECK ((((status = ANY (ARRAY['judge_failed'::text, 'match_failed'::text])) = (reason <> ''::text)) AND (char_length(reason) <= 40))),
    CONSTRAINT chk_schedule_poster_posts_status_vocab CHECK ((status = ANY (ARRAY['unjudged'::text, 'not_relevant'::text, 'judge_failed'::text, 'relevant'::text, 'matched'::text, 'match_failed'::text, 'revoked'::text])))
);

CREATE TABLE public.schedule_poster_rows (
    poster_id bigint NOT NULL,
    ordinal smallint NOT NULL,
    day date NOT NULL,
    start_time text,
    end_time text,
    tz text DEFAULT ''::text NOT NULL,
    source_zone text DEFAULT ''::text NOT NULL,
    status text NOT NULL,
    source_text text NOT NULL,
    badges text[] DEFAULT '{}'::text[] NOT NULL,
    title_ko text NOT NULL,
    with_ko text[] DEFAULT '{}'::text[] NOT NULL,
    place_ko text DEFAULT ''::text NOT NULL,
    tags_ko text[] DEFAULT '{}'::text[] NOT NULL,
    note_ko text DEFAULT ''::text NOT NULL,
    terms jsonb DEFAULT '[]'::jsonb NOT NULL,
    doubt_ko text DEFAULT ''::text NOT NULL,
    warnings text[] DEFAULT '{}'::text[] NOT NULL,
    edited_at timestamp with time zone,
    CONSTRAINT chk_schedule_poster_rows_lists CHECK (((cardinality(badges) <= 40) AND (cardinality(with_ko) <= 40) AND (cardinality(tags_ko) <= 40) AND (cardinality(warnings) <= 40) AND (jsonb_typeof(terms) = 'array'::text))),
    CONSTRAINT chk_schedule_poster_rows_ordinal CHECK (((ordinal >= 1) AND (ordinal <= 100))),
    CONSTRAINT chk_schedule_poster_rows_status_vocab CHECK ((status = ANY (ARRAY['planned'::text, 'tentative'::text, 'cancelled'::text, 'off'::text]))),
    CONSTRAINT chk_schedule_poster_rows_text CHECK ((((char_length(source_text) >= 1) AND (char_length(source_text) <= 1000)) AND ((char_length(title_ko) >= 1) AND (char_length(title_ko) <= 1000)) AND (char_length(place_ko) <= 1000) AND (char_length(note_ko) <= 1000) AND (char_length(doubt_ko) <= 1000) AND (char_length(tz) <= 40) AND (char_length(source_zone) <= 40))),
    CONSTRAINT chk_schedule_poster_rows_time CHECK ((((start_time IS NULL) OR (start_time ~ '^([01]?[0-9]|2[0-9]):[0-5][0-9]$'::text)) AND ((end_time IS NULL) OR (end_time ~ '^([01]?[0-9]|2[0-9]):[0-5][0-9]$'::text))))
);

CREATE TABLE public.schedule_poster_translation_memo (
    id boolean DEFAULT true NOT NULL,
    body text DEFAULT ''::text NOT NULL,
    revision bigint DEFAULT 1 NOT NULL,
    updated_at timestamp with time zone,
    CONSTRAINT chk_schedule_poster_translation_memo_body CHECK ((char_length(body) <= 4000)),
    CONSTRAINT chk_schedule_poster_translation_memo_revision CHECK ((revision >= 1)),
    CONSTRAINT chk_schedule_poster_translation_memo_single CHECK (id)
);

CREATE TABLE public.schedule_posters (
    id bigint NOT NULL,
    channel_id character varying(64) NOT NULL,
    x_user_id text NOT NULL,
    post_url text NOT NULL,
    image_url text NOT NULL,
    posted_at timestamp with time zone NOT NULL,
    text_excerpt text NOT NULL,
    review_status text DEFAULT 'pending_review'::text NOT NULL,
    week_start date,
    week_end date,
    reviewed_at timestamp with time zone,
    translation_status text DEFAULT 'not_requested'::text NOT NULL,
    translation_error text DEFAULT ''::text NOT NULL,
    translated_image bytea,
    translated_mime text,
    translated_at timestamp with time zone,
    revision bigint DEFAULT 1 NOT NULL,
    created_at timestamp with time zone DEFAULT now() NOT NULL,
    updated_at timestamp with time zone DEFAULT now() NOT NULL,
    source text DEFAULT 'x'::text NOT NULL,
    image_sha256 text,
    translation_inputs_sha256 bytea,
    source_transcript text[],
    translation_table text,
    review_requested_at timestamp with time zone DEFAULT now(),
    review_request_reason text,
    reviewed_by text,
    rows_status text DEFAULT 'pending'::text NOT NULL,
    rows_error text DEFAULT ''::text NOT NULL,
    rows_extracted_at timestamp with time zone,
    rows_revision bigint DEFAULT 1 NOT NULL,
    rows_day_shift smallint DEFAULT 0 NOT NULL,
    image_data bytea,
    image_mime text,
    CONSTRAINT chk_schedule_posters_confirmed_week CHECK (((review_status <> 'confirmed'::text) OR (week_start IS NOT NULL))),
    CONSTRAINT chk_schedule_posters_id_positive CHECK ((id > 0)),
    CONSTRAINT chk_schedule_posters_image CHECK ((((image_data IS NULL) AND (image_mime IS NULL)) OR ((image_data IS NOT NULL) AND (image_mime IS NOT NULL) AND (octet_length(image_data) >= 1) AND (image_mime = ANY (ARRAY['image/jpeg'::text, 'image/png'::text, 'image/webp'::text]))))),
    CONSTRAINT chk_schedule_posters_review_request_reason CHECK (((review_request_reason IS NULL) OR ((review_requested_at IS NOT NULL) AND (review_request_reason = ANY (ARRAY['uncertain'::text, 'unjudgeable'::text, 'image_changed'::text, 'period_unread'::text, 'week_rejected'::text, 'week_overlapping'::text, 'stale'::text, 'auto_review_off'::text]))))),
    CONSTRAINT chk_schedule_posters_review_status_vocab CHECK ((review_status = ANY (ARRAY['pending_review'::text, 'confirmed'::text, 'rejected'::text, 'expired'::text]))),
    CONSTRAINT chk_schedule_posters_reviewed_by CHECK (((reviewed_by IS NULL) OR (reviewed_by = ANY (ARRAY['auto'::text, 'admin'::text])))),
    CONSTRAINT chk_schedule_posters_rows_day_shift CHECK (((rows_day_shift >= '-1'::integer) AND (rows_day_shift <= 1))),
    CONSTRAINT chk_schedule_posters_rows_extracted CHECK (((rows_status <> 'succeeded'::text) OR (rows_extracted_at IS NOT NULL))),
    CONSTRAINT chk_schedule_posters_rows_status_vocab CHECK ((rows_status = ANY (ARRAY['pending'::text, 'succeeded'::text, 'failed'::text]))),
    CONSTRAINT chk_schedule_posters_source CHECK ((((source = 'x'::text) AND (x_user_id <> ''::text) AND (post_url ~ '^https://x\.com/i/status/[1-9][0-9]*$'::text) AND (image_url ~~ 'https://pbs.twimg.com/%'::text) AND (image_sha256 IS NULL)) OR ((source = 'youtube_community'::text) AND (x_user_id = ''::text) AND (post_url ~ '^https://www\.youtube\.com/post/[A-Za-z0-9_-]+$'::text) AND (image_url ~~ 'https://yt3.ggpht.com/%'::text) AND (image_sha256 IS NULL)) OR ((source = 'youtube_thumbnail'::text) AND (x_user_id = ''::text) AND (post_url ~ '^https://www\.youtube\.com/watch\?v=[A-Za-z0-9_-]{11}$'::text) AND (image_url = (('https://i.ytimg.com/vi/'::text || substr(post_url, 33)) || '/maxresdefault.jpg'::text)) AND (image_sha256 IS NOT NULL) AND (image_sha256 ~ '^[0-9a-f]{64}$'::text)) OR ((source = 'manual'::text) AND (x_user_id = ''::text) AND (post_url ~ '^[^\x01-\x20\x7F]([^\x01-\x1F\x7F]*[^\x01-\x20\x7F])?$'::text) AND (char_length(post_url) <= 2048) AND (image_url = ''::text) AND (image_sha256 IS NOT NULL) AND (image_sha256 ~ '^[0-9a-f]{64}$'::text)) OR ((source = 'collected'::text) AND (x_user_id = ''::text) AND (post_url ~ '^[^\x01-\x20\x7F]([^\x01-\x1F\x7F]*[^\x01-\x20\x7F])?$'::text) AND (char_length(post_url) <= 2048) AND (image_url = ''::text) AND (image_sha256 IS NULL) AND (image_data IS NULL)))),
    CONSTRAINT chk_schedule_posters_translated_image CHECK ((((translated_image IS NULL) = (translated_mime IS NULL)) AND ((translated_image IS NULL) = (translated_at IS NULL)) AND ((translation_status <> 'succeeded'::text) OR (translated_image IS NOT NULL)) AND ((translation_status <> 'not_requested'::text) OR (translated_image IS NULL)))),
    CONSTRAINT chk_schedule_posters_translated_image_size CHECK (((translated_image IS NULL) OR ((octet_length(translated_image) >= 1) AND (octet_length(translated_image) <= 4194304)))),
    CONSTRAINT chk_schedule_posters_translated_mime CHECK (((translated_mime IS NULL) OR (translated_mime = 'image/jpeg'::text))),
    CONSTRAINT chk_schedule_posters_translation_after_confirm CHECK (((translation_status = 'not_requested'::text) OR (week_start IS NOT NULL))),
    CONSTRAINT chk_schedule_posters_translation_inputs CHECK ((((translation_inputs_sha256 IS NULL) = (source_transcript IS NULL)) AND ((translation_inputs_sha256 IS NULL) = (translation_table IS NULL)) AND ((translation_inputs_sha256 IS NULL) OR (octet_length(translation_inputs_sha256) = 32)) AND ((source_transcript IS NULL) OR ((cardinality(source_transcript) >= 1) AND (cardinality(source_transcript) <= 200))) AND ((translation_table IS NULL) OR ((octet_length(translation_table) >= 1) AND (octet_length(translation_table) <= 262144))))),
    CONSTRAINT chk_schedule_posters_translation_status_vocab CHECK ((translation_status = ANY (ARRAY['not_requested'::text, 'pending'::text, 'succeeded'::text, 'failed'::text]))),
    CONSTRAINT chk_schedule_posters_week_pair CHECK (((week_start IS NULL) = (week_end IS NULL))),
    CONSTRAINT chk_schedule_posters_week_span CHECK (((week_start IS NULL) OR (((week_end - week_start) >= 0) AND ((week_end - week_start) <= 6))))
);

CREATE TABLE public.source_collection_checkpoints (
    provider text NOT NULL,
    observation_kind text NOT NULL,
    subject_key text NOT NULL,
    scope_sha256 text NOT NULL,
    contract_generation bigint NOT NULL,
    last_observation_key text NOT NULL,
    last_evidence_sha256 text NOT NULL,
    last_scheduled_for timestamp with time zone NOT NULL,
    last_success_at timestamp with time zone NOT NULL,
    collection_latency_ms bigint NOT NULL,
    continuity text NOT NULL,
    cursor jsonb,
    last_error_code text,
    last_error_at timestamp with time zone,
    created_at timestamp with time zone DEFAULT now() NOT NULL,
    updated_at timestamp with time zone DEFAULT now() NOT NULL,
    CONSTRAINT chk_source_checkpoint_bounds CHECK (((length(subject_key) >= 1) AND (length(subject_key) <= 256) AND ((length(last_observation_key) >= 1) AND (length(last_observation_key) <= 512)) AND ((last_error_code IS NULL) OR ((length(last_error_code) >= 1) AND (length(last_error_code) <= 128))))),
    CONSTRAINT chk_source_checkpoint_continuity_vocab CHECK ((continuity = ANY (ARRAY['CONTIGUOUS'::text, 'GAP_UNRESOLVED'::text, 'NOT_APPLICABLE'::text]))),
    CONSTRAINT chk_source_checkpoint_cursor CHECK (((cursor IS NULL) OR ((jsonb_typeof(cursor) = 'object'::text) AND (octet_length((cursor)::text) <= 16384)))),
    CONSTRAINT chk_source_checkpoint_error_shape CHECK (((last_error_code IS NULL) = (last_error_at IS NULL))),
    CONSTRAINT chk_source_checkpoint_hashes CHECK (((scope_sha256 ~ '^[0-9a-f]{64}$'::text) AND (last_evidence_sha256 ~ '^[0-9a-f]{64}$'::text))),
    CONSTRAINT source_collection_checkpoints_collection_latency_ms_check CHECK ((collection_latency_ms >= 0)),
    CONSTRAINT source_collection_checkpoints_contract_generation_check CHECK ((contract_generation > 0))
)
WITH (fillfactor='80');

COMMENT ON TABLE public.source_collection_checkpoints IS 'Collector continuity and health metadata; not content deduplication authority.';

CREATE TABLE public.source_observation_applications (
    observation_id bigint NOT NULL,
    entity_key text NOT NULL,
    applied_at timestamp with time zone DEFAULT now() NOT NULL,
    entity_kind_id smallint NOT NULL,
    decision_id smallint NOT NULL,
    CONSTRAINT chk_source_observation_application_bounds CHECK (((length(entity_key) >= 1) AND (length(entity_key) <= 256)))
)
WITH (autovacuum_vacuum_scale_factor='0.05', autovacuum_vacuum_threshold='500');

CREATE TABLE public.source_observation_collisions (
    id bigint NOT NULL,
    existing_observation_id bigint,
    provider text NOT NULL,
    observation_kind text NOT NULL,
    subject_key text NOT NULL,
    observation_key text NOT NULL,
    schema_version smallint NOT NULL,
    contract_generation bigint NOT NULL,
    existing_evidence_sha256 text NOT NULL,
    attempted_evidence_sha256 text CONSTRAINT source_observation_collision_attempted_evidence_sha256_not_null NOT NULL,
    attempted_payload_sha256 text NOT NULL,
    collector_instance text NOT NULL,
    job_key text NOT NULL,
    fence_epoch bigint NOT NULL,
    occurred_at timestamp with time zone DEFAULT now() NOT NULL,
    CONSTRAINT chk_source_observation_collision_bounds CHECK (((length(subject_key) >= 1) AND (length(subject_key) <= 256) AND ((length(observation_key) >= 1) AND (length(observation_key) <= 512)) AND ((length(collector_instance) >= 1) AND (length(collector_instance) <= 128)) AND ((length(job_key) >= 1) AND (length(job_key) <= 512)))),
    CONSTRAINT chk_source_observation_collision_hashes CHECK (((existing_evidence_sha256 ~ '^[0-9a-f]{64}$'::text) AND (attempted_evidence_sha256 ~ '^[0-9a-f]{64}$'::text) AND (attempted_payload_sha256 ~ '^[0-9a-f]{64}$'::text))),
    CONSTRAINT source_observation_collisions_contract_generation_check CHECK ((contract_generation > 0)),
    CONSTRAINT source_observation_collisions_fence_epoch_check CHECK ((fence_epoch > 0)),
    CONSTRAINT source_observation_collisions_schema_version_check CHECK ((schema_version > 0))
);

COMMENT ON TABLE public.source_observation_collisions IS 'Bounded audit for conflicting semantic evidence at one observation identity.';

CREATE SEQUENCE public.source_observation_collisions_id_seq
    START WITH 1
    INCREMENT BY 1
    NO MINVALUE
    NO MAXVALUE
    CACHE 1;

ALTER SEQUENCE public.source_observation_collisions_id_seq OWNED BY public.source_observation_collisions.id;

CREATE TABLE public.source_observation_completeness_values (
    id smallint NOT NULL,
    name text NOT NULL,
    CONSTRAINT chk_source_observation_completeness_values_bounds CHECK (((id > 0) AND ((length(name) >= 1) AND (length(name) <= 64))))
);

CREATE TABLE public.source_observation_consumer_offsets (
    consumer_name text NOT NULL,
    observation_kind text NOT NULL,
    last_processed_id bigint DEFAULT 0 NOT NULL,
    last_effective_at timestamp with time zone,
    last_processed_at timestamp with time zone,
    updated_at timestamp with time zone DEFAULT now() NOT NULL,
    CONSTRAINT chk_source_observation_consumer_offset_bounds CHECK (((length(consumer_name) >= 1) AND (length(consumer_name) <= 128))),
    CONSTRAINT chk_source_observation_consumer_offset_kind_vocab CHECK ((observation_kind = ANY (ARRAY['community_page'::text, 'video_list'::text, 'shorts_list'::text, 'live_snapshot'::text, 'channel_profile'::text, 'channel_photo'::text, 'schedule_snapshot'::text, 'channel_live_check'::text, 'video_live_check'::text]))),
    CONSTRAINT source_observation_consumer_offsets_last_processed_id_check CHECK ((last_processed_id >= 0))
);

CREATE TABLE public.source_observation_continuity_values (
    id smallint NOT NULL,
    name text NOT NULL,
    CONSTRAINT chk_source_observation_continuity_values_bounds CHECK (((id > 0) AND ((length(name) >= 1) AND (length(name) <= 64))))
);

CREATE TABLE public.source_observation_decisions (
    id smallint NOT NULL,
    name text NOT NULL,
    CONSTRAINT chk_source_observation_decision_bounds CHECK (((length(name) >= 1) AND (length(name) <= 128)))
);

ALTER TABLE public.source_observation_decisions ALTER COLUMN id ADD GENERATED ALWAYS AS IDENTITY (
    SEQUENCE NAME public.source_observation_decisions_id_seq
    START WITH 1
    INCREMENT BY 1
    NO MINVALUE
    NO MAXVALUE
    CACHE 1
);

CREATE TABLE public.source_observation_entity_kinds (
    id smallint NOT NULL,
    name text NOT NULL,
    CONSTRAINT chk_source_observation_entity_kind_bounds CHECK (((length(name) >= 1) AND (length(name) <= 64)))
);

ALTER TABLE public.source_observation_entity_kinds ALTER COLUMN id ADD GENERATED ALWAYS AS IDENTITY (
    SEQUENCE NAME public.source_observation_entity_kinds_id_seq
    START WITH 1
    INCREMENT BY 1
    NO MINVALUE
    NO MAXVALUE
    CACHE 1
);

CREATE TABLE public.source_observation_kinds (
    id smallint NOT NULL,
    name text NOT NULL,
    CONSTRAINT chk_source_observation_kinds_bounds CHECK (((id > 0) AND ((length(name) >= 1) AND (length(name) <= 64))))
);

CREATE TABLE public.source_observation_payload_gc_state (
    singleton boolean DEFAULT true NOT NULL,
    cursor_id bigint DEFAULT 0 NOT NULL,
    CONSTRAINT source_observation_payload_gc_state_cursor_id_check CHECK ((cursor_id >= 0)),
    CONSTRAINT source_observation_payload_gc_state_singleton_check CHECK (singleton)
);

CREATE TABLE public.source_observation_payloads (
    id bigint NOT NULL,
    observation_kind text NOT NULL,
    schema_version smallint NOT NULL,
    canonical_profile text NOT NULL,
    payload_sha256 bytea NOT NULL,
    payload jsonb NOT NULL,
    created_at timestamp with time zone DEFAULT now() NOT NULL,
    CONSTRAINT source_observation_payloads_canonical_profile_check CHECK ((canonical_profile = 'source-observation-canonical-json-v1'::text)),
    CONSTRAINT source_observation_payloads_payload_check CHECK (((jsonb_typeof(payload) = 'object'::text) AND (octet_length((payload)::text) <= 1048576))),
    CONSTRAINT source_observation_payloads_payload_sha256_check CHECK ((octet_length(payload_sha256) = 32)),
    CONSTRAINT source_observation_payloads_schema_version_check CHECK ((schema_version > 0))
);
ALTER TABLE ONLY public.source_observation_payloads ALTER COLUMN payload SET COMPRESSION lz4;

ALTER TABLE public.source_observation_payloads ALTER COLUMN id ADD GENERATED BY DEFAULT AS IDENTITY (
    SEQUENCE NAME public.source_observation_payloads_id_seq
    START WITH 1
    INCREMENT BY 1
    NO MINVALUE
    NO MAXVALUE
    CACHE 1
);

CREATE TABLE public.source_observation_provenance_gc_state (
    singleton boolean DEFAULT true NOT NULL,
    cursor_id integer DEFAULT 0 NOT NULL,
    CONSTRAINT source_observation_provenance_gc_state_cursor_id_check CHECK ((cursor_id >= 0)),
    CONSTRAINT source_observation_provenance_gc_state_singleton_check CHECK (singleton)
);

CREATE TABLE public.source_observation_provenances (
    id integer NOT NULL,
    job_key text NOT NULL,
    collector_instance text NOT NULL,
    collection_job_kind text NOT NULL,
    CONSTRAINT chk_source_observation_provenance_bounds CHECK (((length(job_key) >= 1) AND (length(job_key) <= 512) AND ((length(collector_instance) >= 1) AND (length(collector_instance) <= 128)) AND ((length(collection_job_kind) >= 1) AND (length(collection_job_kind) <= 128))))
);

ALTER TABLE public.source_observation_provenances ALTER COLUMN id ADD GENERATED ALWAYS AS IDENTITY (
    SEQUENCE NAME public.source_observation_provenances_id_seq
    START WITH 1
    INCREMENT BY 1
    NO MINVALUE
    NO MAXVALUE
    CACHE 1
);

CREATE TABLE public.source_observation_providers (
    id smallint NOT NULL,
    name text NOT NULL,
    CONSTRAINT chk_source_observation_providers_bounds CHECK (((id > 0) AND ((length(name) >= 1) AND (length(name) <= 64))))
);

CREATE TABLE public.source_observation_queue (
    observation_id bigint NOT NULL,
    status text DEFAULT 'PENDING'::text NOT NULL,
    attempt_count smallint DEFAULT 0 NOT NULL,
    available_at timestamp with time zone DEFAULT now() NOT NULL,
    lease_owner text,
    lease_token text,
    lease_expires_at timestamp with time zone,
    processed_at timestamp with time zone,
    dead_lettered_at timestamp with time zone,
    last_error_code text,
    last_error_detail text,
    updated_at timestamp with time zone DEFAULT now() NOT NULL,
    CONSTRAINT chk_source_observation_queue_bounds CHECK ((((lease_owner IS NULL) OR ((length(lease_owner) >= 1) AND (length(lease_owner) <= 128))) AND ((lease_token IS NULL) OR (lease_token ~ '^[0-9a-f]{64}$'::text)) AND ((last_error_code IS NULL) OR ((length(last_error_code) >= 1) AND (length(last_error_code) <= 128))) AND ((last_error_detail IS NULL) OR (length(last_error_detail) <= 2048)))),
    CONSTRAINT chk_source_observation_queue_lease_shape CHECK ((((status = 'PROCESSING'::text) AND (lease_owner IS NOT NULL) AND (lease_token IS NOT NULL) AND (lease_expires_at IS NOT NULL)) OR ((status <> 'PROCESSING'::text) AND (lease_owner IS NULL) AND (lease_token IS NULL) AND (lease_expires_at IS NULL)))),
    CONSTRAINT chk_source_observation_queue_status_vocab CHECK ((status = ANY (ARRAY['PENDING'::text, 'PROCESSING'::text, 'PROCESSED'::text, 'DEAD_LETTER'::text]))),
    CONSTRAINT chk_source_observation_queue_terminal_shape CHECK ((((status = 'PROCESSED'::text) = (processed_at IS NOT NULL)) AND ((status = 'DEAD_LETTER'::text) = (dead_lettered_at IS NOT NULL)))),
    CONSTRAINT source_observation_queue_attempt_count_check CHECK (((attempt_count >= 0) AND (attempt_count <= 64)))
);

COMMENT ON TABLE public.source_observation_queue IS 'Mutable processing state for immutable source observations.';

CREATE TABLE public.source_observation_repeat_heads (
    provider_id smallint NOT NULL,
    observation_kind_id smallint NOT NULL,
    subject_key text NOT NULL,
    scope_sha256 bytea NOT NULL,
    observation_id bigint NOT NULL,
    payload_id bigint NOT NULL,
    schedule_observed_at jsonb,
    completeness_id smallint NOT NULL,
    continuity_id smallint NOT NULL,
    source_event_at timestamp with time zone,
    contract_generation bigint NOT NULL,
    decision_sha256 bytea NOT NULL
);

CREATE TABLE public.source_observation_repeat_retention_state (
    singleton boolean DEFAULT true NOT NULL,
    cursor_id bigint DEFAULT 0 NOT NULL,
    CONSTRAINT source_observation_repeat_retention_state_cursor_id_check CHECK ((cursor_id >= 0)),
    CONSTRAINT source_observation_repeat_retention_state_singleton_check CHECK (singleton)
);

CREATE TABLE public.source_observation_repeats (
    observation_id bigint NOT NULL
);

CREATE TABLE public.source_observation_replay_epoch (
    singleton boolean DEFAULT true NOT NULL,
    cutoff_received_at timestamp with time zone NOT NULL,
    activated_by text NOT NULL,
    reason text NOT NULL,
    CONSTRAINT chk_source_observation_replay_epoch_attribution CHECK (((length(btrim(activated_by)) >= 1) AND (length(btrim(activated_by)) <= 128) AND (activated_by = btrim(activated_by)) AND ((length(btrim(reason)) >= 1) AND (length(btrim(reason)) <= 1024)) AND (reason = btrim(reason)))),
    CONSTRAINT chk_source_observation_replay_epoch_singleton CHECK (singleton)
);

CREATE TABLE public.source_observation_retention_state (
    singleton boolean DEFAULT true NOT NULL,
    cursor_received_at timestamp with time zone DEFAULT '-infinity'::timestamp with time zone NOT NULL,
    cursor_id bigint DEFAULT 0 NOT NULL,
    upper_received_at timestamp with time zone,
    upper_id bigint,
    CONSTRAINT source_observation_retention_state_check CHECK (((upper_received_at IS NULL) = (upper_id IS NULL))),
    CONSTRAINT source_observation_retention_state_cursor_id_check CHECK ((cursor_id >= 0)),
    CONSTRAINT source_observation_retention_state_singleton_check CHECK (singleton)
);

CREATE TABLE public.source_observation_subject_heads (
    provider text NOT NULL,
    observation_kind text NOT NULL,
    subject_key text NOT NULL,
    source_observation_id bigint NOT NULL,
    evidence_sha256 text NOT NULL,
    effective_at timestamp with time zone NOT NULL,
    updated_at timestamp with time zone DEFAULT now() NOT NULL,
    CONSTRAINT chk_source_observation_subject_head_bounds CHECK (((length(subject_key) >= 1) AND (length(subject_key) <= 256))),
    CONSTRAINT chk_source_observation_subject_head_hash CHECK ((evidence_sha256 ~ '^[0-9a-f]{64}$'::text))
);

CREATE TABLE public.source_observations (
    id bigint NOT NULL,
    subject_key text NOT NULL,
    observation_key bytea NOT NULL,
    schema_version smallint NOT NULL,
    contract_generation bigint NOT NULL,
    scheduled_for timestamp with time zone NOT NULL,
    observed_at timestamp with time zone NOT NULL,
    source_event_at timestamp with time zone,
    received_at timestamp with time zone DEFAULT now() NOT NULL,
    scope_sha256 bytea NOT NULL,
    evidence_sha256 bytea NOT NULL,
    fence_epoch bigint NOT NULL,
    projection_generation bigint NOT NULL,
    payload_id bigint NOT NULL,
    provenance_id integer NOT NULL,
    schedule_observed_at jsonb,
    provider_id smallint NOT NULL,
    observation_kind_id smallint NOT NULL,
    completeness_id smallint NOT NULL,
    continuity_id smallint NOT NULL,
    CONSTRAINT chk_source_observation_hashes CHECK (((octet_length(scope_sha256) = 32) AND (octet_length(evidence_sha256) = 32))),
    CONSTRAINT chk_source_observation_key CHECK ((octet_length(observation_key) = 32)),
    CONSTRAINT chk_source_observation_schedule_observed_at CHECK (((schedule_observed_at IS NULL) OR ((jsonb_typeof(schedule_observed_at) = 'object'::text) AND (schedule_observed_at <> '{}'::jsonb) AND (octet_length((schedule_observed_at)::text) <= 4096)))),
    CONSTRAINT chk_source_observation_text_bounds CHECK (((length(subject_key) >= 1) AND (length(subject_key) <= 256))),
    CONSTRAINT source_observations_contract_generation_check CHECK ((contract_generation > 0)),
    CONSTRAINT source_observations_fence_epoch_check CHECK ((fence_epoch > 0)),
    CONSTRAINT source_observations_projection_generation_check CHECK ((projection_generation > 0)),
    CONSTRAINT source_observations_schema_version_check CHECK ((schema_version > 0))
)
WITH (autovacuum_vacuum_scale_factor='0.05', autovacuum_vacuum_threshold='500', toast.autovacuum_vacuum_scale_factor='0.05', toast.autovacuum_vacuum_threshold='500');

COMMENT ON TABLE public.source_observations IS 'Immutable normalized source evidence.';

CREATE SEQUENCE public.source_observations_id_seq
    START WITH 1
    INCREMENT BY 1
    NO MINVALUE
    NO MAXVALUE
    CACHE 1;

ALTER SEQUENCE public.source_observations_id_seq OWNED BY public.source_observations.id;

CREATE TABLE public.source_reconciliation_conflicts (
    id bigint NOT NULL,
    observation_id bigint,
    provider text NOT NULL,
    observation_kind text NOT NULL,
    subject_key text NOT NULL,
    observation_key text NOT NULL,
    evidence_sha256 text NOT NULL,
    entity_kind text NOT NULL,
    entity_key text NOT NULL,
    field_name text NOT NULL,
    effective_at timestamp with time zone NOT NULL,
    existing_value_sha256 text NOT NULL,
    attempted_value_sha256 text NOT NULL,
    decision text NOT NULL,
    created_at timestamp with time zone DEFAULT now() NOT NULL,
    CONSTRAINT chk_source_reconciliation_conflict_bounds CHECK (((length(subject_key) >= 1) AND (length(subject_key) <= 256) AND ((length(observation_key) >= 1) AND (length(observation_key) <= 512)) AND ((length(entity_kind) >= 1) AND (length(entity_kind) <= 64)) AND ((length(entity_key) >= 1) AND (length(entity_key) <= 256)) AND ((length(field_name) >= 1) AND (length(field_name) <= 128)))),
    CONSTRAINT chk_source_reconciliation_conflict_hashes CHECK (((evidence_sha256 ~ '^[0-9a-f]{64}$'::text) AND (existing_value_sha256 ~ '^[0-9a-f]{64}$'::text) AND (attempted_value_sha256 ~ '^[0-9a-f]{64}$'::text))),
    CONSTRAINT source_reconciliation_conflicts_decision_check CHECK ((decision = ANY (ARRAY['KEEP_EXISTING'::text, 'UNRESOLVED'::text])))
);

CREATE SEQUENCE public.source_reconciliation_conflicts_id_seq
    START WITH 1
    INCREMENT BY 1
    NO MINVALUE
    NO MAXVALUE
    CACHE 1;

ALTER SEQUENCE public.source_reconciliation_conflicts_id_seq OWNED BY public.source_reconciliation_conflicts.id;

CREATE TABLE public.x_space_session (
    id integer NOT NULL,
    revision bigint DEFAULT 0 NOT NULL,
    active_revision bigint DEFAULT 0 NOT NULL,
    active_ciphertext bytea,
    candidate_ciphertext bytea,
    state text DEFAULT 'unconfigured'::text NOT NULL,
    candidate_state text DEFAULT 'idle'::text NOT NULL,
    last_error text DEFAULT ''::text NOT NULL,
    candidate_error text DEFAULT ''::text NOT NULL,
    last_checked_at timestamp with time zone,
    last_success_at timestamp with time zone,
    next_check_at timestamp with time zone,
    updated_at timestamp with time zone DEFAULT now() NOT NULL,
    CONSTRAINT chk_x_space_session_candidate_state_vocab CHECK ((candidate_state = ANY (ARRAY['idle'::text, 'pending'::text, 'accepted'::text, 'rejected'::text]))),
    CONSTRAINT chk_x_space_session_state_vocab CHECK ((state = ANY (ARRAY['unconfigured'::text, 'connected'::text, 'auth_required'::text, 'rate_limited'::text, 'error'::text]))),
    CONSTRAINT x_space_session_id_check CHECK ((id = 1))
);

CREATE TABLE public.x_space_starts (
    space_id character varying(64) NOT NULL,
    payload jsonb NOT NULL,
    first_seen_at timestamp with time zone DEFAULT now() NOT NULL
);

CREATE TABLE public.youtube_broadcast_type_decisions (
    video_id character varying(20) NOT NULL,
    title character varying(500) NOT NULL,
    outcome text NOT NULL,
    broadcast_type text,
    confidence double precision,
    model text NOT NULL,
    decided_at timestamp with time zone DEFAULT now() NOT NULL,
    CONSTRAINT chk_youtube_broadcast_type_decisions_answer CHECK ((((outcome = 'decided'::text) = (broadcast_type IS NOT NULL)) AND ((broadcast_type IS NULL) = (confidence IS NULL)))),
    CONSTRAINT chk_youtube_broadcast_type_decisions_confidence CHECK (((confidence IS NULL) OR ((confidence >= (0)::double precision) AND (confidence <= (1)::double precision)))),
    CONSTRAINT chk_youtube_broadcast_type_decisions_model CHECK (((length(model) >= 1) AND (length(model) <= 64))),
    CONSTRAINT chk_youtube_broadcast_type_decisions_outcome_vocab CHECK ((outcome = ANY (ARRAY['decided'::text, 'blocked'::text]))),
    CONSTRAINT chk_youtube_broadcast_type_decisions_type_vocab CHECK (((broadcast_type IS NULL) OR (broadcast_type = ANY (ARRAY['game'::text, 'talk'::text, 'singing'::text, 'asmr'::text, 'membership'::text, 'event'::text, 'horse_racing'::text, 'watchalong'::text, 'news'::text, 'other'::text]))))
);

CREATE TABLE public.youtube_channel_live_checks (
    channel_id character varying(64) NOT NULL,
    provider text NOT NULL,
    outcome text NOT NULL,
    selected_video_id character varying(20),
    channel_identity_confirmed boolean NOT NULL,
    unknown_reason text,
    observation_id bigint,
    evidence_sha256 text NOT NULL,
    scheduled_for timestamp with time zone NOT NULL,
    effective_at timestamp with time zone NOT NULL,
    observed_at timestamp with time zone NOT NULL,
    received_at timestamp with time zone NOT NULL,
    updated_at timestamp with time zone DEFAULT now() NOT NULL,
    CONSTRAINT chk_youtube_channel_live_checks_effective_clock CHECK ((effective_at = scheduled_for)),
    CONSTRAINT chk_youtube_channel_live_checks_hash CHECK ((evidence_sha256 ~ '^[0-9a-f]{64}$'::text)),
    CONSTRAINT chk_youtube_channel_live_checks_identity CHECK (((length((channel_id)::text) >= 1) AND (length((channel_id)::text) <= 64) AND ((selected_video_id IS NULL) OR ((length((selected_video_id)::text) >= 1) AND (length((selected_video_id)::text) <= 20))))),
    CONSTRAINT chk_youtube_channel_live_checks_outcome_shape CHECK ((((outcome = 'UNKNOWN'::text) = (unknown_reason IS NOT NULL)) AND ((outcome = 'UNKNOWN'::text) OR channel_identity_confirmed) AND ((outcome <> 'CHANNEL_PAGE'::text) OR (selected_video_id IS NULL)) AND ((outcome <> ALL (ARRAY['LIVE_VIDEO'::text, 'UPCOMING_VIDEO'::text])) OR (selected_video_id IS NOT NULL)) AND ((unknown_reason IS NULL) OR (unknown_reason <> ALL (ARRAY['identity_missing'::text, 'identity_mismatch'::text])) OR (NOT channel_identity_confirmed)))),
    CONSTRAINT chk_youtube_channel_live_checks_outcome_vocab CHECK ((outcome = ANY (ARRAY['LIVE_VIDEO'::text, 'UPCOMING_VIDEO'::text, 'CHANNEL_PAGE'::text, 'UNKNOWN'::text]))),
    CONSTRAINT chk_youtube_channel_live_checks_provider CHECK ((provider = 'youtubejs'::text)),
    CONSTRAINT chk_youtube_channel_live_checks_unknown_reason_vocab CHECK (((unknown_reason IS NULL) OR (unknown_reason = ANY (ARRAY['identity_missing'::text, 'identity_mismatch'::text, 'contradictory_fields'::text, 'structure_unrecognized'::text, 'not_waiting_state'::text, 'login_required_unclassified'::text, 'error_unclassified'::text, 'request_failed'::text]))))
);

CREATE TABLE public.youtube_channel_photo_heads (
    channel_id text NOT NULL,
    kind text NOT NULL,
    identity text DEFAULT ''::text NOT NULL,
    url text DEFAULT ''::text NOT NULL,
    width integer DEFAULT 0 NOT NULL,
    height integer DEFAULT 0 NOT NULL,
    effective_at timestamp with time zone,
    candidate_identity text DEFAULT ''::text NOT NULL,
    candidate_url text DEFAULT ''::text NOT NULL,
    candidate_width integer DEFAULT 0 NOT NULL,
    candidate_height integer DEFAULT 0 NOT NULL,
    candidate_slots smallint DEFAULT 0 NOT NULL,
    candidate_first_scheduled_for timestamp with time zone,
    candidate_last_scheduled_for timestamp with time zone,
    candidate_first_received_at timestamp with time zone,
    updated_at timestamp with time zone DEFAULT now() NOT NULL,
    CONSTRAINT chk_youtube_photo_head_bounds CHECK (((length(identity) <= 520) AND (length(url) <= 2048) AND (length(candidate_identity) <= 520) AND (length(candidate_url) <= 2048) AND ((width >= 0) AND (width <= 20000)) AND ((height >= 0) AND (height <= 20000)) AND ((candidate_width >= 0) AND (candidate_width <= 20000)) AND ((candidate_height >= 0) AND (candidate_height <= 20000)) AND ((candidate_slots >= 0) AND (candidate_slots <= 32767)))),
    CONSTRAINT chk_youtube_photo_head_channel CHECK (((length(channel_id) >= 1) AND (length(channel_id) <= 64))),
    CONSTRAINT chk_youtube_photo_head_kind CHECK ((kind = ANY (ARRAY['avatar'::text, 'banner'::text])))
);

CREATE TABLE public.youtube_channel_photo_variants (
    channel_id text NOT NULL,
    kind text NOT NULL,
    provider text NOT NULL,
    scheduled_for timestamp with time zone NOT NULL,
    url text NOT NULL,
    width integer DEFAULT 0 NOT NULL,
    height integer DEFAULT 0 NOT NULL,
    stable_media_id text DEFAULT ''::text NOT NULL,
    content_fingerprint text DEFAULT ''::text NOT NULL,
    observation_id bigint,
    effective_at timestamp with time zone NOT NULL,
    received_at timestamp with time zone NOT NULL,
    CONSTRAINT chk_youtube_photo_variant_channel CHECK (((length(channel_id) >= 1) AND (length(channel_id) <= 64))),
    CONSTRAINT chk_youtube_photo_variant_dims CHECK (((width >= 0) AND (width <= 20000) AND ((height >= 0) AND (height <= 20000)))),
    CONSTRAINT chk_youtube_photo_variant_identity CHECK (((length(stable_media_id) <= 512) AND ((content_fingerprint = ''::text) OR (content_fingerprint ~ '^[0-9a-f]{64}$'::text)))),
    CONSTRAINT chk_youtube_photo_variant_kind CHECK ((kind = ANY (ARRAY['avatar'::text, 'banner'::text]))),
    CONSTRAINT chk_youtube_photo_variant_provider CHECK ((provider = ANY (ARRAY['youtubejs'::text, 'holodex'::text, 'hololive_official'::text]))),
    CONSTRAINT chk_youtube_photo_variant_url CHECK (((length(url) >= 8) AND (length(url) <= 2048) AND (url ~~ 'https://%'::text)))
);

CREATE TABLE public.youtube_channel_profile_evidence (
    channel_id text NOT NULL,
    scheduled_for timestamp with time zone NOT NULL,
    provider text NOT NULL,
    observation_id bigint,
    handle_present boolean NOT NULL,
    handle text DEFAULT ''::text NOT NULL,
    description_present boolean NOT NULL,
    description text DEFAULT ''::text NOT NULL,
    country_present boolean NOT NULL,
    country text DEFAULT ''::text NOT NULL,
    joined_date_present boolean NOT NULL,
    joined_date text DEFAULT ''::text NOT NULL,
    complete boolean NOT NULL,
    effective_at timestamp with time zone NOT NULL,
    received_at timestamp with time zone NOT NULL,
    CONSTRAINT chk_youtube_profile_evidence_bounds CHECK (((length(handle) <= 256) AND (octet_length(description) <= 4096) AND (length(country) <= 50) AND (length(joined_date) <= 256))),
    CONSTRAINT chk_youtube_profile_evidence_channel CHECK (((length(channel_id) >= 1) AND (length(channel_id) <= 64))),
    CONSTRAINT chk_youtube_profile_evidence_provider CHECK ((provider = ANY (ARRAY['youtubejs'::text, 'holodex'::text, 'hololive_official'::text])))
);

CREATE TABLE public.youtube_channel_profile_heads (
    channel_id text NOT NULL,
    handle_set boolean DEFAULT false NOT NULL,
    handle text DEFAULT ''::text NOT NULL,
    handle_effective_at timestamp with time zone,
    description_set boolean DEFAULT false NOT NULL,
    description text DEFAULT ''::text NOT NULL,
    description_effective_at timestamp with time zone,
    description_empty_slots smallint DEFAULT 0 NOT NULL,
    description_empty_first_scheduled_for timestamp with time zone,
    description_empty_last_scheduled_for timestamp with time zone,
    description_empty_first_received_at timestamp with time zone,
    country_set boolean DEFAULT false NOT NULL,
    country text DEFAULT ''::text NOT NULL,
    country_effective_at timestamp with time zone,
    country_empty_slots smallint DEFAULT 0 NOT NULL,
    country_empty_first_scheduled_for timestamp with time zone,
    country_empty_last_scheduled_for timestamp with time zone,
    country_empty_first_received_at timestamp with time zone,
    joined_date_set boolean DEFAULT false NOT NULL,
    joined_date text DEFAULT ''::text NOT NULL,
    joined_date_effective_at timestamp with time zone,
    updated_at timestamp with time zone DEFAULT now() NOT NULL,
    CONSTRAINT chk_youtube_profile_head_bounds CHECK (((length(handle) <= 256) AND (octet_length(description) <= 4096) AND (length(country) <= 50) AND (length(joined_date) <= 256) AND ((description_empty_slots >= 0) AND (description_empty_slots <= 32767)) AND ((country_empty_slots >= 0) AND (country_empty_slots <= 32767)))),
    CONSTRAINT chk_youtube_profile_head_channel CHECK (((length(channel_id) >= 1) AND (length(channel_id) <= 64)))
);

CREATE TABLE public.youtube_channel_profiles (
    channel_id character varying(64) NOT NULL,
    avatar jsonb,
    banner jsonb,
    updated_at timestamp with time zone DEFAULT now() NOT NULL
);

CREATE TABLE public.youtube_collection_job_leases (
    job_key text NOT NULL,
    provider text NOT NULL,
    job_class text NOT NULL,
    collection_job_kind text NOT NULL,
    subject_key text NOT NULL,
    projection_generation bigint NOT NULL,
    poll_interval_ms bigint NOT NULL,
    slot_state text DEFAULT 'IDLE'::text NOT NULL,
    scheduled_for timestamp with time zone NOT NULL,
    next_due_at timestamp with time zone NOT NULL,
    retry_not_before timestamp with time zone,
    fence_epoch bigint DEFAULT 0 NOT NULL,
    owner_instance text,
    lease_expires_at timestamp with time zone,
    last_completed_at timestamp with time zone,
    last_error_code text,
    updated_at timestamp with time zone DEFAULT now() NOT NULL,
    last_failure_code text,
    last_failure_class text,
    last_failure_detail text,
    last_failure_at timestamp with time zone,
    membership_kinds text[] DEFAULT '{}'::text[] NOT NULL,
    membership_exact_subject boolean DEFAULT false NOT NULL,
    membership_target_count integer DEFAULT 0 NOT NULL,
    CONSTRAINT chk_youtube_collection_job_identity CHECK (((length(job_key) >= 1) AND (length(job_key) <= 512) AND ((length(collection_job_kind) >= 1) AND (length(collection_job_kind) <= 128)) AND ((length(subject_key) >= 1) AND (length(subject_key) <= 256)) AND ((owner_instance IS NULL) OR ((length(owner_instance) >= 1) AND (length(owner_instance) <= 128))) AND ((last_error_code IS NULL) OR ((length(last_error_code) >= 1) AND (length(last_error_code) <= 128))))),
    CONSTRAINT chk_youtube_collection_job_last_failure_shape CHECK ((((last_failure_code IS NULL) AND (last_failure_class IS NULL) AND (last_failure_detail IS NULL) AND (last_failure_at IS NULL)) OR ((last_failure_code IS NOT NULL) AND ((length(last_failure_code) >= 1) AND (length(last_failure_code) <= 128)) AND (last_failure_class IS NOT NULL) AND (last_failure_class ~ '^[A-Za-z][A-Za-z0-9_]{0,63}$'::text) AND (last_failure_detail IS NOT NULL) AND (octet_length(last_failure_detail) <= 2048) AND (last_failure_at IS NOT NULL)))),
    CONSTRAINT chk_youtube_collection_job_membership_count CHECK ((membership_target_count >= 0)),
    CONSTRAINT chk_youtube_collection_job_provider_vocab CHECK ((provider = ANY (ARRAY['holodex'::text, 'youtubejs'::text, 'hololive_official'::text]))),
    CONSTRAINT chk_youtube_collection_job_slot_shape CHECK ((((slot_state = 'IDLE'::text) AND (owner_instance IS NULL) AND (lease_expires_at IS NULL) AND (retry_not_before IS NULL)) OR ((slot_state = 'ACTIVE'::text) AND (owner_instance IS NOT NULL) AND (lease_expires_at IS NOT NULL) AND (retry_not_before IS NULL)) OR ((slot_state = 'DEFERRED'::text) AND (owner_instance IS NULL) AND (lease_expires_at IS NULL) AND (retry_not_before IS NOT NULL)))),
    CONSTRAINT youtube_collection_job_leases_fence_epoch_check CHECK ((fence_epoch >= 0)),
    CONSTRAINT youtube_collection_job_leases_job_class_check CHECK ((job_class = ANY (ARRAY['GLOBAL'::text, 'SUBJECT'::text]))),
    CONSTRAINT youtube_collection_job_leases_poll_interval_ms_check CHECK (((poll_interval_ms >= 1000) AND (poll_interval_ms <= 86400000))),
    CONSTRAINT youtube_collection_job_leases_slot_state_check CHECK ((slot_state = ANY (ARRAY['IDLE'::text, 'ACTIVE'::text, 'DEFERRED'::text])))
);

CREATE TABLE public.youtube_collection_projection_generations (
    generation bigint NOT NULL,
    status text NOT NULL,
    row_count integer NOT NULL,
    projection_sha256 text CONSTRAINT youtube_collection_projection_genera_projection_sha256_not_null NOT NULL,
    valid_until timestamp with time zone NOT NULL,
    created_at timestamp with time zone DEFAULT now() NOT NULL,
    activated_at timestamp with time zone,
    eligibility_version bigint DEFAULT 1 CONSTRAINT youtube_collection_projection_gene_eligibility_version_not_null NOT NULL,
    validity_refreshed_at timestamp with time zone,
    CONSTRAINT chk_youtube_collection_projection_activation_shape CHECK ((((status = 'STAGING'::text) AND (activated_at IS NULL)) OR ((status = ANY (ARRAY['CURRENT'::text, 'RETIRED'::text])) AND (activated_at IS NOT NULL)))),
    CONSTRAINT chk_youtube_projection_eligibility_version CHECK ((eligibility_version > 0)),
    CONSTRAINT youtube_collection_projection_generatio_projection_sha256_check CHECK ((projection_sha256 ~ '^[0-9a-f]{64}$'::text)),
    CONSTRAINT youtube_collection_projection_generations_row_count_check CHECK ((row_count >= 0)),
    CONSTRAINT youtube_collection_projection_generations_status_check CHECK ((status = ANY (ARRAY['STAGING'::text, 'CURRENT'::text, 'RETIRED'::text])))
);

ALTER TABLE public.youtube_collection_projection_generations ALTER COLUMN generation ADD GENERATED ALWAYS AS IDENTITY (
    SEQUENCE NAME public.youtube_collection_projection_generations_generation_seq
    START WITH 1
    INCREMENT BY 1
    NO MINVALUE
    NO MAXVALUE
    CACHE 1
);

CREATE VIEW public.youtube_collection_runtime_kinds AS
 SELECT column1 AS kind,
    column2 AS observation_kind,
    column3 AS rpc_per_kind
   FROM ( VALUES ('youtubejs_channel_live'::text,'live_snapshot'::text,false), ('youtubejs_channel_live_check'::text,'channel_live_check'::text,false), ('youtubejs_video_live'::text,'video_live_check'::text,false), ('community_collect'::text,'community_page'::text,false), ('youtubejs_content'::text,'video_list'::text,true), ('youtubejs_content'::text,'shorts_list'::text,true), ('youtubejs_channel_metadata'::text,'channel_profile'::text,false), ('youtubejs_channel_metadata'::text,'channel_photo'::text,false)) "*VALUES*";

CREATE TABLE public.youtube_collection_target_reasons (
    projection_generation bigint CONSTRAINT youtube_collection_target_reason_projection_generation_not_null NOT NULL,
    subject_key text NOT NULL,
    observation_kind text NOT NULL,
    reason_kind text NOT NULL,
    reason_key text NOT NULL,
    CONSTRAINT chk_youtube_collection_target_reason_bounds CHECK (((length(reason_kind) >= 1) AND (length(reason_kind) <= 128) AND ((length(reason_key) >= 1) AND (length(reason_key) <= 512))))
);

CREATE TABLE public.youtube_collection_targets (
    projection_generation bigint NOT NULL,
    subject_key text NOT NULL,
    observation_kind text NOT NULL,
    priority smallint NOT NULL,
    poll_interval_ms bigint NOT NULL,
    enabled boolean NOT NULL,
    created_at timestamp with time zone DEFAULT now() NOT NULL,
    member_since_generation bigint,
    not_before timestamp with time zone,
    CONSTRAINT chk_youtube_collection_target_kind_vocab CHECK ((observation_kind = ANY (ARRAY['community_page'::text, 'video_list'::text, 'shorts_list'::text, 'live_snapshot'::text, 'channel_profile'::text, 'channel_photo'::text, 'schedule_snapshot'::text, 'channel_live_check'::text, 'video_live_check'::text]))),
    CONSTRAINT chk_youtube_collection_target_member_since CHECK (((member_since_generation IS NULL) OR ((member_since_generation >= 1) AND (member_since_generation <= projection_generation)))),
    CONSTRAINT chk_youtube_collection_target_subject CHECK (((length(subject_key) >= 1) AND (length(subject_key) <= 256))),
    CONSTRAINT youtube_collection_targets_poll_interval_ms_check CHECK (((poll_interval_ms >= 1000) AND (poll_interval_ms <= 86400000))),
    CONSTRAINT youtube_collection_targets_priority_check CHECK (((priority >= 0) AND (priority <= 100)))
);

CREATE TABLE public.youtube_community_posts (
    post_id character varying(50) NOT NULL,
    channel_id character varying(64) NOT NULL,
    author_name character varying(200),
    author_photo jsonb,
    content_text text,
    published_text character varying(100),
    like_count bigint DEFAULT 0,
    comment_count bigint DEFAULT 0,
    images jsonb,
    attached_video character varying(20),
    first_seen_at timestamp with time zone DEFAULT now() NOT NULL,
    last_seen_at timestamp with time zone DEFAULT now() NOT NULL,
    published_at timestamp with time zone
);

CREATE TABLE public.youtube_community_shorts_alarm_states (
    kind text NOT NULL,
    post_id character varying(50) NOT NULL,
    content_id character varying(50) NOT NULL,
    channel_id character varying(64) NOT NULL,
    actual_published_at timestamp with time zone,
    detected_at timestamp with time zone NOT NULL,
    alarm_sent_at timestamp with time zone,
    delivery_status text DEFAULT 'DETECTED'::character varying NOT NULL,
    created_at timestamp with time zone DEFAULT now() NOT NULL,
    updated_at timestamp with time zone DEFAULT now() NOT NULL,
    CONSTRAINT chk_youtube_community_shorts_alarm_states_delivery_status_vocab CHECK ((delivery_status = ANY (ARRAY['DETECTED'::text, 'SENT'::text]))),
    CONSTRAINT chk_youtube_community_shorts_alarm_states_kind_vocab CHECK ((kind = ANY (ARRAY['NEW_VIDEO'::text, 'NEW_SHORT'::text, 'LIVE_STREAM'::text, 'COMMUNITY_POST'::text])))
)
WITH (autovacuum_vacuum_scale_factor='0.02', autovacuum_vacuum_threshold='50', autovacuum_analyze_scale_factor='0.02', autovacuum_analyze_threshold='50');

CREATE TABLE public.youtube_community_shorts_source_posts (
    kind text NOT NULL,
    post_id character varying(50) NOT NULL,
    channel_id character varying(64) NOT NULL,
    actual_published_at timestamp with time zone,
    detected_at timestamp with time zone NOT NULL,
    created_at timestamp with time zone DEFAULT now() NOT NULL,
    updated_at timestamp with time zone DEFAULT now() NOT NULL,
    CONSTRAINT chk_youtube_community_shorts_source_posts_kind_vocab CHECK ((kind = ANY (ARRAY['NEW_VIDEO'::text, 'NEW_SHORT'::text, 'LIVE_STREAM'::text, 'COMMUNITY_POST'::text])))
);

CREATE TABLE public.youtube_content_absence_slots (
    channel_id character varying(50) NOT NULL,
    observation_kind text NOT NULL,
    scheduled_for timestamp with time zone NOT NULL,
    observation_id bigint,
    evidence_sha256 bytea NOT NULL,
    effective_at timestamp with time zone NOT NULL,
    received_at timestamp with time zone NOT NULL,
    scope_sha256 bytea NOT NULL,
    coverage jsonb NOT NULL,
    CONSTRAINT chk_youtube_content_absence_bounds CHECK (((length((channel_id)::text) >= 1) AND (length((channel_id)::text) <= 50))),
    CONSTRAINT chk_youtube_content_absence_coverage CHECK (((jsonb_typeof(coverage) = 'object'::text) AND (octet_length((coverage)::text) <= 8192))),
    CONSTRAINT chk_youtube_content_absence_hashes CHECK (((octet_length(scope_sha256) = 32) AND (octet_length(evidence_sha256) = 32))),
    CONSTRAINT chk_youtube_content_absence_kind CHECK ((observation_kind = ANY (ARRAY['video_list'::text, 'shorts_list'::text])))
);
ALTER TABLE ONLY public.youtube_content_absence_slots ALTER COLUMN coverage SET COMPRESSION lz4;

CREATE TABLE public.youtube_content_alarm_tracking (
    kind text NOT NULL,
    content_id character varying(50) NOT NULL,
    channel_id character varying(64) NOT NULL,
    actual_published_at timestamp with time zone,
    detected_at timestamp with time zone NOT NULL,
    alarm_sent_at timestamp with time zone,
    alarm_latency_millis bigint,
    alarm_latency_exceeded boolean,
    delivery_status text DEFAULT 'PENDING'::character varying NOT NULL,
    latency_classification_status character varying(40),
    delay_source character varying(40),
    internal_delay_cause character varying(40),
    created_at timestamp with time zone DEFAULT now() NOT NULL,
    updated_at timestamp with time zone DEFAULT now() NOT NULL,
    canonical_content_id character varying(50) NOT NULL,
    CONSTRAINT chk_youtube_content_alarm_tracking_delivery_status_vocab CHECK ((delivery_status = ANY (ARRAY[('PENDING'::character varying)::text, ('SENT'::character varying)::text]))),
    CONSTRAINT chk_youtube_content_alarm_tracking_kind_vocab CHECK ((kind = ANY (ARRAY['NEW_VIDEO'::text, 'NEW_SHORT'::text, 'LIVE_STREAM'::text, 'COMMUNITY_POST'::text])))
)
WITH (autovacuum_vacuum_scale_factor='0.05', autovacuum_vacuum_threshold='100', autovacuum_analyze_scale_factor='0.05', autovacuum_analyze_threshold='100');

CREATE TABLE public.youtube_content_channel_heads (
    channel_id character varying(50) NOT NULL,
    observation_kind text NOT NULL,
    earliest_complete_effective_at timestamp with time zone,
    updated_at timestamp with time zone DEFAULT now() NOT NULL,
    earliest_baseline_effective_at timestamp with time zone,
    CONSTRAINT chk_youtube_content_channel_head_bounds CHECK (((length((channel_id)::text) >= 1) AND (length((channel_id)::text) <= 50))),
    CONSTRAINT chk_youtube_content_channel_head_kind CHECK ((observation_kind = ANY (ARRAY['video_list'::text, 'shorts_list'::text])))
);

CREATE TABLE public.youtube_content_evidence_clocks (
    video_id character varying(20) NOT NULL,
    first_positive_effective_at timestamp with time zone CONSTRAINT youtube_content_evidence_cl_first_positive_effective_a_not_null NOT NULL,
    last_positive_effective_at timestamp with time zone CONSTRAINT youtube_content_evidence_cl_last_positive_effective_at_not_null NOT NULL,
    last_positive_received_at timestamp with time zone CONSTRAINT youtube_content_evidence_clo_last_positive_received_at_not_null NOT NULL,
    last_positive_value_sha256 text CONSTRAINT youtube_content_evidence_cl_last_positive_value_sha256_not_null NOT NULL,
    last_positive_scope_sha256 text CONSTRAINT youtube_content_evidence_cl_last_positive_scope_sha256_not_null NOT NULL,
    last_positive_coverage jsonb NOT NULL,
    last_negative_effective_at timestamp with time zone,
    last_negative_received_at timestamp with time zone,
    first_absence_scheduled_for timestamp with time zone,
    second_absence_scheduled_for timestamp with time zone,
    last_absence_observation_id bigint,
    missing_since_effective_at timestamp with time zone,
    consecutive_absence_slots smallint DEFAULT 0 CONSTRAINT youtube_content_evidence_clo_consecutive_absence_slots_not_null NOT NULL,
    withdrawn_at timestamp with time zone,
    updated_at timestamp with time zone DEFAULT now() NOT NULL,
    novelty_pending boolean DEFAULT false NOT NULL,
    CONSTRAINT chk_youtube_content_clock_coverage CHECK (((jsonb_typeof(last_positive_coverage) = 'object'::text) AND (octet_length((last_positive_coverage)::text) <= 8192))),
    CONSTRAINT chk_youtube_content_clock_hashes CHECK (((last_positive_value_sha256 ~ '^[0-9a-f]{64}$'::text) AND (last_positive_scope_sha256 ~ '^[0-9a-f]{64}$'::text))),
    CONSTRAINT chk_youtube_content_clock_video_id CHECK (((length((video_id)::text) >= 1) AND (length((video_id)::text) <= 20))),
    CONSTRAINT youtube_content_evidence_clocks_consecutive_absence_slots_check CHECK (((consecutive_absence_slots >= 0) AND (consecutive_absence_slots <= 32767)))
);

CREATE TABLE public.youtube_content_watermarks (
    channel_id character varying(64) NOT NULL,
    watermark_type character varying(20) NOT NULL,
    initialized boolean DEFAULT false NOT NULL,
    last_content_id character varying(50),
    updated_at timestamp with time zone DEFAULT now() NOT NULL,
    CONSTRAINT chk_youtube_content_watermarks_watermark_type_vocab CHECK (((watermark_type)::text = ANY (ARRAY[('VIDEO'::character varying)::text, ('SHORT'::character varying)::text, ('COMMUNITY_POST'::character varying)::text])))
);

CREATE TABLE public.youtube_live_absence_slots (
    observation_id bigint NOT NULL,
    scheduled_for timestamp with time zone NOT NULL,
    evidence_sha256 bytea NOT NULL,
    effective_at timestamp with time zone NOT NULL,
    received_at timestamp with time zone NOT NULL,
    scope_sha256 bytea NOT NULL,
    coverage jsonb NOT NULL,
    CONSTRAINT chk_youtube_live_absence_hashes CHECK (((octet_length(scope_sha256) = 32) AND (octet_length(evidence_sha256) = 32))),
    CONSTRAINT chk_youtube_live_absence_slots_coverage CHECK (((jsonb_typeof(coverage) = 'object'::text) AND (jsonb_typeof((coverage -> 'requested_channel_ids'::text)) = 'array'::text)))
);
ALTER TABLE ONLY public.youtube_live_absence_slots ALTER COLUMN coverage SET COMPRESSION lz4;

CREATE TABLE public.youtube_live_pending_ends (
    video_id text NOT NULL,
    channel_id character varying(64) NOT NULL,
    kind text NOT NULL,
    observation_id bigint NOT NULL,
    effective_at timestamp with time zone NOT NULL,
    received_at timestamp with time zone NOT NULL,
    scheduled_for timestamp with time zone NOT NULL,
    ended_at timestamp with time zone,
    negative_eligible boolean NOT NULL,
    scope_covers boolean NOT NULL,
    CONSTRAINT chk_youtube_live_pending_ends_kind_vocab CHECK ((kind = ANY (ARRAY['EXPLICIT_END'::text, 'EXPLICIT_CANCEL'::text, 'SCOPED_ABSENCE'::text]))),
    CONSTRAINT chk_youtube_live_pending_ends_video_id CHECK (((length(video_id) >= 1) AND (length(video_id) <= 128)))
);

CREATE TABLE public.youtube_live_reconciliation_heads (
    video_id text NOT NULL,
    status text NOT NULL,
    last_upcoming_positive_at timestamp with time zone,
    last_upcoming_positive_seen_at timestamp with time zone,
    last_live_positive_at timestamp with time zone,
    last_live_positive_seen_at timestamp with time zone,
    last_end_evidence_at timestamp with time zone,
    last_complete_absence_at timestamp with time zone,
    last_absence_scheduled_for timestamp with time zone,
    consecutive_absence_slots smallint DEFAULT 0 CONSTRAINT youtube_live_reconciliation__consecutive_absence_slots_not_null NOT NULL,
    end_candidate_kind text,
    end_candidate_observation_id bigint,
    next_end_check_at timestamp with time zone,
    ended_at timestamp with time zone,
    end_reason text,
    updated_at timestamp with time zone DEFAULT now() NOT NULL,
    first_absence_scheduled_for timestamp with time zone,
    second_absence_scheduled_for timestamp with time zone,
    last_absence_observation_id bigint DEFAULT 0 CONSTRAINT youtube_live_reconciliation_last_absence_observation_i_not_null NOT NULL,
    ignored_absence_scheduled_for timestamp with time zone[] DEFAULT '{}'::timestamp with time zone[] CONSTRAINT youtube_live_reconciliation_ignored_absence_scheduled__not_null NOT NULL,
    unresolvable_since timestamp with time zone,
    CONSTRAINT chk_youtube_live_head_candidate_shape CHECK ((((end_candidate_kind IS NULL) AND (end_candidate_observation_id IS NULL) AND (next_end_check_at IS NULL)) OR ((end_candidate_kind IS NOT NULL) AND (end_candidate_observation_id IS NOT NULL) AND (next_end_check_at IS NOT NULL)))),
    CONSTRAINT chk_youtube_live_head_video_id CHECK (((length(video_id) >= 1) AND (length(video_id) <= 128))),
    CONSTRAINT chk_youtube_live_reconciliation_heads_end_reason_vocab CHECK ((end_reason = ANY (ARRAY['EXPLICIT_END'::text, 'CANCELLED_BEFORE_LIVE'::text, 'SCOPED_ABSENCE'::text, 'UNRESOLVABLE_VIDEO'::text]))),
    CONSTRAINT youtube_live_reconciliation_hea_consecutive_absence_slots_check CHECK (((consecutive_absence_slots >= 0) AND (consecutive_absence_slots <= 32767))),
    CONSTRAINT youtube_live_reconciliation_heads_end_candidate_kind_check CHECK ((end_candidate_kind = ANY (ARRAY['EXPLICIT_END'::text, 'EXPLICIT_CANCEL'::text, 'SCOPED_ABSENCE'::text]))),
    CONSTRAINT youtube_live_reconciliation_heads_status_check CHECK ((status = ANY (ARRAY['UPCOMING'::text, 'LIVE'::text, 'ENDED'::text])))
);
ALTER TABLE ONLY public.youtube_live_reconciliation_heads ALTER COLUMN ignored_absence_scheduled_for SET STATISTICS 0;
ALTER TABLE ONLY public.youtube_live_reconciliation_heads ALTER COLUMN ignored_absence_scheduled_for SET COMPRESSION lz4;

COMMENT ON COLUMN public.youtube_live_reconciliation_heads.unresolvable_since IS '마지막 LIVE positive 이후 영상 확인이 identity_missing으로만 이어진 첫 관측 시각. positive가 지우며 UNRESOLVABLE_VIDEO 종료의 ended_at 하한이다.';

CREATE TABLE public.youtube_live_review_receipt_facts (
    receipt_id uuid NOT NULL,
    video_id text NOT NULL,
    recorded_at timestamp with time zone NOT NULL,
    facts jsonb NOT NULL
);
ALTER TABLE ONLY public.youtube_live_review_receipt_facts ALTER COLUMN facts SET COMPRESSION lz4;

COMMENT ON TABLE public.youtube_live_review_receipt_facts IS '검토 영수증 기록 시 youtube_live_review_receipt_semantic_facts(original_snapshot)로 고정한 영수증 쪽 의미 사실이다. 영수증이 append-only라 이 행도 변경·삭제를 거부한다. youtube_live_review_semantic_facts 정의를 바꾸는 migration은 같은 파일에서 이 표를 TRUNCATE한 뒤 모든 영수증으로 다시 채워야 한다. 다시 채우지 않으면 기존 영수증이 현재 사실과 맞지 않아 검토가 다시 열린다.';

CREATE TABLE public.youtube_live_review_receipts (
    receipt_id uuid NOT NULL,
    video_id text NOT NULL,
    snapshot_sha256 text NOT NULL,
    original_snapshot jsonb NOT NULL,
    evidence_refs jsonb NOT NULL,
    disposition text NOT NULL,
    operator_id text NOT NULL,
    reason text NOT NULL,
    recorded_at timestamp with time zone DEFAULT clock_timestamp() NOT NULL,
    CONSTRAINT youtube_live_review_receipts_disposition_check CHECK ((disposition = 'closed_unresolved'::text)),
    CONSTRAINT youtube_live_review_receipts_operator_id_check CHECK (((length(operator_id) >= 1) AND (length(operator_id) <= 128) AND (operator_id = btrim(operator_id)) AND (operator_id !~ '[[:cntrl:]]'::text))),
    CONSTRAINT youtube_live_review_receipts_original_snapshot_check CHECK ((octet_length((original_snapshot)::text) <= 262144)),
    CONSTRAINT youtube_live_review_receipts_reason_check CHECK (((length(reason) >= 1) AND (length(reason) <= 1024) AND (reason = btrim(reason)) AND (reason !~ '[[:cntrl:]]'::text))),
    CONSTRAINT youtube_live_review_receipts_snapshot_sha256_check CHECK ((snapshot_sha256 ~ '^[0-9a-f]{64}$'::text))
);
ALTER TABLE ONLY public.youtube_live_review_receipts ALTER COLUMN original_snapshot SET COMPRESSION lz4;

CREATE TABLE public.youtube_live_runtime_state (
    video_id text NOT NULL,
    channel_id text,
    session_status text,
    head_status text,
    scheduled_start_time timestamp with time zone,
    lifecycle_origin text,
    last_live_positive_at timestamp with time zone,
    last_live_positive_seen_at timestamp with time zone,
    last_upcoming_positive_at timestamp with time zone,
    last_upcoming_positive_seen_at timestamp with time zone,
    availability_at timestamp with time zone,
    availability_seen_at timestamp with time zone,
    unresolvable_since timestamp with time zone,
    reviewed_at timestamp with time zone,
    CONSTRAINT youtube_live_runtime_state_check CHECK (((channel_id IS NULL) = (session_status IS NULL))),
    CONSTRAINT youtube_live_runtime_state_check1 CHECK ((COALESCE((session_status = ANY (ARRAY['LIVE'::text, 'UPCOMING'::text])), false) OR COALESCE((head_status = ANY (ARRAY['LIVE'::text, 'UPCOMING'::text])), false))),
    CONSTRAINT youtube_live_runtime_state_head_status_check CHECK ((head_status = ANY (ARRAY['UPCOMING'::text, 'LIVE'::text, 'ENDED'::text]))),
    CONSTRAINT youtube_live_runtime_state_lifecycle_origin_check CHECK ((lifecycle_origin = ANY (ARRAY['metadata_only'::text, 'observed'::text, 'legacy_unknown'::text]))),
    CONSTRAINT youtube_live_runtime_state_session_status_check CHECK ((session_status = ANY (ARRAY['UPCOMING'::text, 'LIVE'::text, 'ENDED'::text])))
);

COMMENT ON TABLE public.youtube_live_runtime_state IS 'session 또는 head가 LIVE/UPCOMING인 영상의 동기 읽기 모델. ENDED 상대 행과 session 없는 head도 보존한다. reviewed_at은 현재 검토 가능하고 정확한 310 의미 사실이 일치하는 영수증 중 최대 기록 시각이다. 원본 writer는 같은 READ COMMITTED 트랜잭션 끝에서 변경 key로 refresh_youtube_live_runtime_state()를 호출한다. 관측 writer는 lock_youtube_live_runtime_state_shared(), 배제 경로는 lock_youtube_live_runtime_state()를 원본 잠금보다 먼저 잡는다.';

CREATE TABLE public.youtube_live_session_application_heads (
    video_id text NOT NULL,
    observation_id bigint NOT NULL
);

CREATE TABLE public.youtube_live_sessions (
    video_id character varying(20) NOT NULL,
    channel_id character varying(64) NOT NULL,
    status text NOT NULL,
    title character varying(500),
    scheduled_start_time timestamp with time zone,
    started_at timestamp with time zone,
    ended_at timestamp with time zone,
    last_seen_at timestamp with time zone DEFAULT now() NOT NULL,
    live_first_seen_at timestamp with time zone,
    topic_id text DEFAULT ''::text NOT NULL,
    thumbnail_url text DEFAULT ''::text NOT NULL,
    is_premiere boolean,
    lifecycle_origin text NOT NULL,
    status_observed_at timestamp with time zone,
    schedule_observed_at timestamp with time zone,
    title_observed_at timestamp with time zone,
    history_sort_at timestamp with time zone GENERATED ALWAYS AS (COALESCE(ended_at, started_at, scheduled_start_time, last_seen_at)) STORED,
    times_source text DEFAULT 'observed'::text NOT NULL,
    CONSTRAINT chk_youtube_live_sessions_lifecycle_origin_vocab CHECK ((lifecycle_origin = ANY (ARRAY['metadata_only'::text, 'observed'::text, 'legacy_unknown'::text]))),
    CONSTRAINT chk_youtube_live_sessions_status_vocab CHECK ((status = ANY (ARRAY[('UPCOMING'::character varying)::text, ('LIVE'::character varying)::text, ('ENDED'::character varying)::text]))),
    CONSTRAINT chk_youtube_live_sessions_times_source_vocab CHECK ((times_source = ANY (ARRAY['observed'::text, 'provider'::text])))
)
WITH (fillfactor='90');

CREATE TABLE public.youtube_live_time_finalizations (
    video_id character varying(20) NOT NULL,
    queue text NOT NULL,
    outcome text NOT NULL,
    reason text,
    attempts smallint DEFAULT 0 NOT NULL,
    deferrals smallint DEFAULT 0 NOT NULL,
    retry_base_at timestamp with time zone,
    next_attempt_at timestamp with time zone,
    last_attempt_at timestamp with time zone,
    observation_id bigint,
    observed_started_at timestamp with time zone,
    observed_ended_at timestamp with time zone,
    enqueued_at timestamp with time zone DEFAULT now() NOT NULL,
    completed_at timestamp with time zone,
    updated_at timestamp with time zone DEFAULT now() NOT NULL,
    CONSTRAINT chk_youtube_live_time_finalizations_counts CHECK (((attempts >= 0) AND (attempts <= 4) AND ((deferrals >= 0) AND (deferrals <= 12)))),
    CONSTRAINT chk_youtube_live_time_finalizations_outcome_vocab CHECK ((outcome = ANY (ARRAY['pending'::text, 'finalized'::text, 'exhausted'::text, 'conflict'::text, 'members_only'::text, 'reverted'::text]))),
    CONSTRAINT chk_youtube_live_time_finalizations_queue_vocab CHECK ((queue = ANY (ARRAY['new'::text, 'backlog'::text]))),
    CONSTRAINT chk_youtube_live_time_finalizations_reason CHECK (((reason IS NULL) OR ((length(reason) >= 1) AND (length(reason) <= 64)))),
    CONSTRAINT chk_youtube_live_time_finalizations_state CHECK (
CASE outcome
    WHEN 'pending'::text THEN ((completed_at IS NULL) AND ((next_attempt_at IS NOT NULL) OR ((queue = 'backlog'::text) AND (attempts = 0) AND (deferrals = 0))))
    WHEN 'finalized'::text THEN ((completed_at IS NOT NULL) AND (next_attempt_at IS NULL) AND (reason IS NULL))
    WHEN 'members_only'::text THEN ((completed_at IS NOT NULL) AND (next_attempt_at IS NULL))
    WHEN 'reverted'::text THEN ((completed_at IS NOT NULL) AND (next_attempt_at IS NULL))
    ELSE ((completed_at IS NOT NULL) AND (next_attempt_at IS NULL) AND (reason IS NOT NULL))
END)
);

CREATE TABLE public.youtube_notification_delivery (
    id bigint NOT NULL,
    outbox_id bigint NOT NULL,
    room_id character varying(100) NOT NULL,
    status text DEFAULT 'PENDING'::character varying NOT NULL,
    attempt_count integer DEFAULT 0 NOT NULL,
    next_attempt_at timestamp with time zone DEFAULT now() NOT NULL,
    created_at timestamp with time zone DEFAULT now() NOT NULL,
    locked_at timestamp with time zone,
    sent_at timestamp with time zone,
    error text,
    row_version bigint DEFAULT 0 NOT NULL,
    send_request_id text,
    locked_by text,
    CONSTRAINT chk_youtube_notification_delivery_row_version CHECK (((row_version IS NOT NULL) AND (row_version >= 0))),
    CONSTRAINT chk_youtube_notification_delivery_status_vocab CHECK ((status = ANY (ARRAY[('PENDING'::character varying)::text, ('SENDING'::character varying)::text, ('SENT'::character varying)::text, ('FAILED'::character varying)::text, ('QUARANTINED'::character varying)::text])))
)
WITH (autovacuum_vacuum_scale_factor='0.02', autovacuum_vacuum_threshold='50', autovacuum_analyze_scale_factor='0.02', autovacuum_analyze_threshold='50');

CREATE SEQUENCE public.youtube_notification_delivery_id_seq
    START WITH 1
    INCREMENT BY 1
    NO MINVALUE
    NO MAXVALUE
    CACHE 1;

ALTER SEQUENCE public.youtube_notification_delivery_id_seq OWNED BY public.youtube_notification_delivery.id;

CREATE TABLE public.youtube_notification_delivery_ledger (
    kind text NOT NULL,
    logical_id character varying(50) NOT NULL,
    room_id character varying(100) NOT NULL,
    status text NOT NULL,
    first_recorded_at timestamp with time zone NOT NULL,
    updated_at timestamp with time zone NOT NULL,
    sent_at timestamp with time zone,
    quarantined_at timestamp with time zone,
    source_delivery_id bigint,
    CONSTRAINT chk_youtube_notification_delivery_ledger_identity CHECK (((length(btrim((logical_id)::text)) > 0) AND (length(btrim((room_id)::text)) > 0) AND ((logical_id)::text = btrim((logical_id)::text)) AND ((room_id)::text = btrim((room_id)::text)))),
    CONSTRAINT chk_youtube_notification_delivery_ledger_kind_vocab CHECK ((kind = ANY (ARRAY['NEW_VIDEO'::text, 'NEW_SHORT'::text, 'LIVE_STREAM'::text, 'COMMUNITY_POST'::text]))),
    CONSTRAINT chk_youtube_notification_delivery_ledger_shape CHECK ((((status = 'SENT'::text) AND (sent_at IS NOT NULL)) OR ((status = 'QUARANTINED'::text) AND (sent_at IS NULL) AND (quarantined_at IS NOT NULL)))),
    CONSTRAINT chk_youtube_notification_delivery_ledger_source CHECK (((source_delivery_id IS NULL) OR (source_delivery_id > 0))),
    CONSTRAINT chk_youtube_notification_delivery_ledger_status CHECK ((status = ANY (ARRAY['SENT'::text, 'QUARANTINED'::text]))),
    CONSTRAINT chk_youtube_notification_delivery_ledger_time_order CHECK (((updated_at >= first_recorded_at) AND ((sent_at IS NULL) OR (sent_at >= first_recorded_at)) AND ((quarantined_at IS NULL) OR (quarantined_at >= first_recorded_at))))
);

CREATE TABLE public.youtube_notification_delivery_telemetry (
    id bigint NOT NULL,
    delivery_id bigint NOT NULL,
    attempt_ordinal integer CONSTRAINT youtube_notification_delivery_telemetr_attempt_ordinal_not_null NOT NULL,
    outbox_id bigint NOT NULL,
    channel_id character varying(64) NOT NULL,
    content_id character varying(50) NOT NULL,
    room_id character varying(100) NOT NULL,
    alarm_type text NOT NULL,
    dedupe_key text NOT NULL,
    delivery_mode character varying(20) NOT NULL,
    send_result character varying(20) NOT NULL,
    failure_reason character varying(100),
    event_at timestamp with time zone NOT NULL,
    next_attempt_at timestamp with time zone DEFAULT now() CONSTRAINT youtube_notification_delivery_telemetr_next_attempt_at_not_null NOT NULL,
    created_at timestamp with time zone DEFAULT now() NOT NULL,
    locked_at timestamp with time zone,
    logged_at timestamp with time zone,
    error text,
    delivery_path character varying(100) DEFAULT 'youtube_outbox_dispatcher'::character varying NOT NULL,
    post_id character varying(50) NOT NULL,
    attempt_started_at timestamp with time zone,
    attempt_finished_at timestamp with time zone,
    actual_published_at timestamp with time zone,
    detected_at timestamp with time zone,
    alarm_sent_at timestamp with time zone,
    alarm_latency_millis bigint,
    CONSTRAINT chk_youtube_notification_delivery_telemetry_alarm_type_vocab CHECK ((alarm_type = ANY (ARRAY[('LIVE'::character varying)::text, ('COMMUNITY'::character varying)::text, ('SHORTS'::character varying)::text, ('BIRTHDAY'::character varying)::text, ('ANNIVERSARY'::character varying)::text])))
)
WITH (autovacuum_vacuum_scale_factor='0.02', autovacuum_vacuum_threshold='50', autovacuum_analyze_scale_factor='0.02', autovacuum_analyze_threshold='50');

CREATE SEQUENCE public.youtube_notification_delivery_telemetry_id_seq
    START WITH 1
    INCREMENT BY 1
    NO MINVALUE
    NO MAXVALUE
    CACHE 1;

ALTER SEQUENCE public.youtube_notification_delivery_telemetry_id_seq OWNED BY public.youtube_notification_delivery_telemetry.id;

CREATE TABLE public.youtube_notification_outbox (
    id bigint NOT NULL,
    kind text NOT NULL,
    channel_id character varying(64) NOT NULL,
    content_id character varying(50) NOT NULL,
    payload jsonb NOT NULL,
    status text DEFAULT 'PENDING'::character varying NOT NULL,
    created_at timestamp with time zone DEFAULT now() NOT NULL,
    locked_at timestamp with time zone,
    sent_at timestamp with time zone,
    error text,
    attempt_count integer DEFAULT 0 NOT NULL,
    next_attempt_at timestamp with time zone DEFAULT now() NOT NULL,
    terminal_at timestamp with time zone,
    CONSTRAINT chk_youtube_notification_outbox_kind_vocab CHECK ((kind = ANY (ARRAY['NEW_VIDEO'::text, 'NEW_SHORT'::text, 'LIVE_STREAM'::text, 'COMMUNITY_POST'::text]))),
    CONSTRAINT chk_youtube_notification_outbox_status_vocab CHECK ((status = ANY (ARRAY[('PENDING'::character varying)::text, ('SENT'::character varying)::text, ('FAILED'::character varying)::text])))
)
WITH (autovacuum_vacuum_scale_factor='0.02', autovacuum_vacuum_threshold='50', autovacuum_analyze_scale_factor='0.02', autovacuum_analyze_threshold='50');

CREATE SEQUENCE public.youtube_notification_outbox_id_seq
    START WITH 1
    INCREMENT BY 1
    NO MINVALUE
    NO MAXVALUE
    CACHE 1;

ALTER SEQUENCE public.youtube_notification_outbox_id_seq OWNED BY public.youtube_notification_outbox.id;

CREATE TABLE public.youtube_notification_send_request (
    base_id text NOT NULL,
    room_id character varying(100) NOT NULL,
    message text NOT NULL,
    message_hash text NOT NULL,
    route text NOT NULL,
    dedupe_keys text[] NOT NULL,
    member_ids bigint[] NOT NULL,
    generation integer DEFAULT 0 NOT NULL,
    created_at timestamp with time zone DEFAULT now() NOT NULL,
    handoff_request_id text,
    handoff_next_check_at timestamp with time zone,
    handoff_checked_at timestamp with time zone,
    handoff_settled_action text,
    handoff_settled_claim_xid text,
    CONSTRAINT chk_youtube_send_request_handoff_settled CHECK ((((handoff_settled_action IS NULL) = (handoff_settled_claim_xid IS NULL)) AND ((handoff_settled_action IS NULL) OR ((handoff_settled_action = ANY (ARRAY['complete'::text, 'reissue'::text, 'exhaust'::text, 'quarantine'::text, 'pause_room'::text, 'closed'::text])) AND (handoff_settled_claim_xid <> ''::text) AND (handoff_next_check_at IS NULL))))),
    CONSTRAINT chk_youtube_send_request_handoff_shape CHECK ((((handoff_request_id IS NULL) OR ((length(handoff_request_id) >= 1) AND (length(handoff_request_id) <= 256))) AND ((handoff_next_check_at IS NULL) OR ((handoff_request_id IS NOT NULL) AND (handoff_checked_at IS NULL))) AND ((handoff_checked_at IS NULL) OR (handoff_request_id IS NOT NULL)) AND ((handoff_request_id IS NULL) OR (handoff_checked_at IS NOT NULL) OR (handoff_next_check_at IS NOT NULL)))),
    CONSTRAINT youtube_notification_send_request_dedupe_keys_check CHECK ((cardinality(dedupe_keys) > 0)),
    CONSTRAINT youtube_notification_send_request_generation_check CHECK (((generation >= 0) AND (generation <= 2))),
    CONSTRAINT youtube_notification_send_request_member_ids_check CHECK ((cardinality(member_ids) > 0)),
    CONSTRAINT youtube_notification_send_request_route_check CHECK ((route = ANY (ARRAY['text'::text, 'richtext'::text])))
);

CREATE TABLE public.youtube_schedule_items (
    group_key text NOT NULL,
    provider text NOT NULL,
    external_id text NOT NULL,
    video_id text DEFAULT ''::text NOT NULL,
    channel_id text DEFAULT ''::text NOT NULL,
    title text NOT NULL,
    scheduled_at timestamp with time zone NOT NULL,
    ended_at timestamp with time zone,
    is_live boolean DEFAULT false NOT NULL,
    updated_at timestamp with time zone DEFAULT now() NOT NULL,
    collabo_talent_names text[] DEFAULT '{}'::text[] NOT NULL,
    observed_at timestamp with time zone,
    CONSTRAINT chk_youtube_schedule_item_bounds CHECK (((length(group_key) >= 1) AND (length(group_key) <= 256) AND ((length(external_id) >= 1) AND (length(external_id) <= 256)) AND (length(video_id) <= 128) AND (length(channel_id) <= 256) AND ((length(title) >= 1) AND (length(title) <= 4096)))),
    CONSTRAINT chk_youtube_schedule_item_collabo_talent_names CHECK (public.youtube_schedule_collabo_talent_names_valid(collabo_talent_names)),
    CONSTRAINT chk_youtube_schedule_item_provider CHECK ((provider = ANY (ARRAY['youtubejs'::text, 'holodex'::text, 'hololive_official'::text])))
);

COMMENT ON COLUMN public.youtube_schedule_items.collabo_talent_names IS 'Official schedule collaboTalents[].name evidence. Empty means solo or no guests. Not used for owner identity.';

CREATE TABLE public.youtube_video_availability (
    video_id character varying(20) NOT NULL,
    channel_id character varying(64) NOT NULL,
    provider text NOT NULL,
    identity_confirmed boolean NOT NULL,
    availability text NOT NULL,
    method text NOT NULL,
    unknown_reason text,
    observation_id bigint,
    evidence_sha256 text NOT NULL,
    scheduled_for timestamp with time zone NOT NULL,
    effective_at timestamp with time zone NOT NULL,
    observed_at timestamp with time zone NOT NULL,
    received_at timestamp with time zone NOT NULL,
    updated_at timestamp with time zone DEFAULT now() NOT NULL,
    CONSTRAINT chk_youtube_video_availability_availability_vocab CHECK ((availability = ANY (ARRAY['PUBLIC'::text, 'MEMBERS_ONLY'::text, 'PUBLIC_UNAVAILABLE'::text, 'UNKNOWN'::text]))),
    CONSTRAINT chk_youtube_video_availability_effective_clock CHECK ((effective_at = scheduled_for)),
    CONSTRAINT chk_youtube_video_availability_hash CHECK ((evidence_sha256 ~ '^[0-9a-f]{64}$'::text)),
    CONSTRAINT chk_youtube_video_availability_identity CHECK (((length((video_id)::text) >= 1) AND (length((video_id)::text) <= 20) AND ((length((channel_id)::text) >= 1) AND (length((channel_id)::text) <= 64)))),
    CONSTRAINT chk_youtube_video_availability_method_vocab CHECK ((method = ANY (ARRAY['player_public'::text, 'player_members_only'::text, 'player_private'::text, 'unknown'::text]))),
    CONSTRAINT chk_youtube_video_availability_provider CHECK ((provider = 'youtubejs'::text)),
    CONSTRAINT chk_youtube_video_availability_shape CHECK (((((availability = 'PUBLIC'::text) AND (method = 'player_public'::text)) OR ((availability = 'MEMBERS_ONLY'::text) AND (method = 'player_members_only'::text)) OR ((availability = 'PUBLIC_UNAVAILABLE'::text) AND (method = 'player_private'::text)) OR ((availability = 'UNKNOWN'::text) AND (method = 'unknown'::text))) AND ((availability = 'UNKNOWN'::text) = (unknown_reason IS NOT NULL)) AND ((availability = 'UNKNOWN'::text) OR identity_confirmed) AND ((unknown_reason IS DISTINCT FROM 'availability_unclassified'::text) OR identity_confirmed) AND ((unknown_reason IS NULL) OR (unknown_reason <> ALL (ARRAY['identity_missing'::text, 'identity_mismatch'::text])) OR (NOT identity_confirmed)))),
    CONSTRAINT chk_youtube_video_availability_unknown_reason_vocab CHECK (((unknown_reason IS NULL) OR (unknown_reason = ANY (ARRAY['identity_missing'::text, 'identity_mismatch'::text, 'contradictory_fields'::text, 'structure_unrecognized'::text, 'not_waiting_state'::text, 'login_required_unclassified'::text, 'error_unclassified'::text, 'request_failed'::text, 'availability_unclassified'::text]))))
);

CREATE TABLE public.youtube_videos (
    video_id character varying(20) NOT NULL,
    channel_id character varying(64) NOT NULL,
    title character varying(500) NOT NULL,
    thumbnail jsonb,
    duration character varying(20),
    published_text character varying(100),
    published_at timestamp with time zone,
    is_short boolean DEFAULT false NOT NULL,
    is_live_replay boolean DEFAULT false NOT NULL,
    view_count bigint DEFAULT 0,
    first_seen_at timestamp with time zone DEFAULT now() NOT NULL,
    last_seen_at timestamp with time zone DEFAULT now() NOT NULL
);

ALTER TABLE ONLY public.acl_rooms ALTER COLUMN id SET DEFAULT nextval('public.acl_rooms_id_seq'::regclass);

ALTER TABLE ONLY public.acl_settings ALTER COLUMN id SET DEFAULT nextval('public.acl_settings_id_seq'::regclass);

ALTER TABLE ONLY public.alarm_dispatch_admin_actions ALTER COLUMN id SET DEFAULT nextval('public.alarm_dispatch_admin_actions_id_seq'::regclass);

ALTER TABLE ONLY public.alarm_dispatch_deliveries ALTER COLUMN id SET DEFAULT nextval('public.alarm_dispatch_deliveries_id_seq'::regclass);

ALTER TABLE ONLY public.alarm_dispatch_event_collisions ALTER COLUMN id SET DEFAULT nextval('public.alarm_dispatch_event_collisions_id_seq'::regclass);

ALTER TABLE ONLY public.alarm_dispatch_events ALTER COLUMN id SET DEFAULT nextval('public.alarm_dispatch_events_id_seq'::regclass);

ALTER TABLE ONLY public.alarm_dispatch_send_units ALTER COLUMN id SET DEFAULT nextval('public.alarm_dispatch_send_units_id_seq'::regclass);

ALTER TABLE ONLY public.alarms ALTER COLUMN id SET DEFAULT nextval('public.alarms_id_seq'::regclass);

ALTER TABLE ONLY public.members ALTER COLUMN id SET DEFAULT nextval('public.members_id_seq'::regclass);

ALTER TABLE ONLY public.message_strings ALTER COLUMN id SET DEFAULT nextval('public.message_strings_id_seq'::regclass);

ALTER TABLE ONLY public.notification_template_revisions ALTER COLUMN id SET DEFAULT nextval('public.notification_template_revisions_id_seq'::regclass);

ALTER TABLE ONLY public.notification_templates ALTER COLUMN id SET DEFAULT nextval('public.notification_templates_id_seq'::regclass);

ALTER TABLE ONLY public.source_observation_collisions ALTER COLUMN id SET DEFAULT nextval('public.source_observation_collisions_id_seq'::regclass);

ALTER TABLE ONLY public.source_observations ALTER COLUMN id SET DEFAULT nextval('public.source_observations_id_seq'::regclass);

ALTER TABLE ONLY public.source_reconciliation_conflicts ALTER COLUMN id SET DEFAULT nextval('public.source_reconciliation_conflicts_id_seq'::regclass);

ALTER TABLE ONLY public.youtube_notification_delivery ALTER COLUMN id SET DEFAULT nextval('public.youtube_notification_delivery_id_seq'::regclass);

ALTER TABLE ONLY public.youtube_notification_delivery_telemetry ALTER COLUMN id SET DEFAULT nextval('public.youtube_notification_delivery_telemetry_id_seq'::regclass);

ALTER TABLE ONLY public.youtube_notification_outbox ALTER COLUMN id SET DEFAULT nextval('public.youtube_notification_outbox_id_seq'::regclass);

INSERT INTO public.event_grade_consumer_offsets (region, applied_seq) VALUES ('jp', 0);
INSERT INTO public.event_grade_consumer_offsets (region, applied_seq) VALUES ('us', 0);
INSERT INTO public.event_grade_consumer_offsets (region, applied_seq) VALUES ('as', 0);

INSERT INTO public.event_grade_regions (region, published_seq, catalog_observed_at, catalog_attempt_started_at) VALUES ('jp', 0, NULL, NULL);
INSERT INTO public.event_grade_regions (region, published_seq, catalog_observed_at, catalog_attempt_started_at) VALUES ('us', 0, NULL, NULL);
INSERT INTO public.event_grade_regions (region, published_seq, catalog_observed_at, catalog_attempt_started_at) VALUES ('as', 0, NULL, NULL);

INSERT INTO public.member_schedule_card_templates (member_id, template) VALUES (26, 'orbit');

INSERT INTO public.members (id, slug, channel_id, english_name, japanese_name, korean_name, status, is_graduated, aliases, photo, photo_updated_at, org, suborg, sync_source, chzzk_channel_id, twitch_user_id, short_korean_name, birthday, debut_date, units, official_link) VALUES (2, 'sameko-saba', 'UCxsZ6NCzjU_t4YSxQLBcM5A', 'Sameko Saba', '鮫子サバ', '사메코 사바', 'active', false, '{"ja": ["サバ", "鮫子"], "ko": ["사바", "사메코"]}', NULL, NULL, 'Independents', NULL, 'manual', NULL, NULL, '사바', NULL, NULL, '{}', NULL);
INSERT INTO public.members (id, slug, channel_id, english_name, japanese_name, korean_name, status, is_graduated, aliases, photo, photo_updated_at, org, suborg, sync_source, chzzk_channel_id, twitch_user_id, short_korean_name, birthday, debut_date, units, official_link) VALUES (1, 'yuuki-sakuna', 'UCrV1Hf5r8P148idjoSfrGEQ', 'Yuuki Sakuna', '結城さくな', '유우키 사쿠나', 'active', false, '{"ja": ["さくな", "さくたん"], "ko": ["사쿠나", "사쿠탄"]}', NULL, NULL, 'Independents', NULL, 'manual', NULL, NULL, '사쿠나', NULL, NULL, '{}', NULL);
INSERT INTO public.members (id, slug, channel_id, english_name, japanese_name, korean_name, status, is_graduated, aliases, photo, photo_updated_at, org, suborg, sync_source, chzzk_channel_id, twitch_user_id, short_korean_name, birthday, debut_date, units, official_link) VALUES (10, 'hanako-nana', 'UCcA21_PzN1EhNe7xS4MJGsQ', 'Hanako Nana', '華子ナナ', '하나코 나나', 'active', false, '{"ja": ["華子", "ナナ"], "ko": ["나나", "나교수님", "77년생", "쌍칠아재", "굴리트"]}', NULL, NULL, 'Stellive', NULL, 'holodex', '4d812b586ff63f8a2946e64fa860bbf5', NULL, '나나', NULL, NULL, '{}', NULL);
INSERT INTO public.members (id, slug, channel_id, english_name, japanese_name, korean_name, status, is_graduated, aliases, photo, photo_updated_at, org, suborg, sync_source, chzzk_channel_id, twitch_user_id, short_korean_name, birthday, debut_date, units, official_link) VALUES (8, 'akane-lize', 'UC9m5xP6u69zXpD7MscY-uYQ', 'Akane Lize', '朱音リゼ', '아카네 리제', 'active', false, '{"ja": ["朱音", "リゼ"], "ko": ["리제", "리제황녀", "피엔나", "저챗퀸", "천마"]}', NULL, NULL, 'Stellive', NULL, 'holodex', '4325b1d5bbc321fad3042306646e2e50', NULL, '리제', NULL, NULL, '{}', NULL);
INSERT INTO public.members (id, slug, channel_id, english_name, japanese_name, korean_name, status, is_graduated, aliases, photo, photo_updated_at, org, suborg, sync_source, chzzk_channel_id, twitch_user_id, short_korean_name, birthday, debut_date, units, official_link) VALUES (4, 'ayatsuno-yuni', 'UClbYIn9LDbbFZ9w2shX3K0g', 'Ayatsuno Yuni', '純角ユニ', '아야츠노 유니', 'active', false, '{"ja": ["純角", "ユニ"], "ko": ["유니", "유니링", "유니찌", "정윤희"]}', NULL, NULL, 'Stellive', NULL, 'holodex', '45e71a76e949e16a34764deb962f9d9f', NULL, '유니', NULL, NULL, '{}', NULL);
INSERT INTO public.members (id, slug, channel_id, english_name, japanese_name, korean_name, status, is_graduated, aliases, photo, photo_updated_at, org, suborg, sync_source, chzzk_channel_id, twitch_user_id, short_korean_name, birthday, debut_date, units, official_link) VALUES (3, 'airi-kanna', 'UC6YnTqZidFg4WUiXpiCtSSQ', 'Airi Kanna', '藍里かんな', '아이리 칸나', 'graduated', true, '{"ja": ["藍里", "かんな"], "ko": ["칸나", "대장용", "락용", "간나"]}', NULL, NULL, 'Stellive', NULL, 'holodex', '82136e09328ffc9143924707293a566d', NULL, '칸나', NULL, NULL, '{}', NULL);
INSERT INTO public.members (id, slug, channel_id, english_name, japanese_name, korean_name, status, is_graduated, aliases, photo, photo_updated_at, org, suborg, sync_source, chzzk_channel_id, twitch_user_id, short_korean_name, birthday, debut_date, units, official_link) VALUES (5, 'arahashi-tabi', 'UCq-U-D8O6_6e4X6r-z9V0w', 'Arahashi Tabi', '荒橋タビ', '아라하시 타비', 'active', false, '{"ja": ["荒橋", "タビ"], "ko": ["타비", "뿡댕이", "댕댕이", "닌자타비"]}', NULL, NULL, 'Stellive', NULL, 'holodex', 'a6c4ddb09cdb160478996007bff35296', NULL, '타비', NULL, NULL, '{}', NULL);
INSERT INTO public.members (id, slug, channel_id, english_name, japanese_name, korean_name, status, is_graduated, aliases, photo, photo_updated_at, org, suborg, sync_source, chzzk_channel_id, twitch_user_id, short_korean_name, birthday, debut_date, units, official_link) VALUES (6, 'shirayuki-hina', 'UC99CUC6yR6O_uXyS_3K7yKA', 'Shirayuki Hina', '白雪ひな', '시라유키 히나', 'active', false, '{"ja": ["白雪", "ひな"], "ko": ["히나", "히나피", "공주", "흰눈곰", "존 히나"]}', NULL, NULL, 'Stellive', NULL, 'holodex', 'b044e3a3b9259246bc92e863e7d3f3b8', NULL, '히나', NULL, NULL, '{}', NULL);
INSERT INTO public.members (id, slug, channel_id, english_name, japanese_name, korean_name, status, is_graduated, aliases, photo, photo_updated_at, org, suborg, sync_source, chzzk_channel_id, twitch_user_id, short_korean_name, birthday, debut_date, units, official_link) VALUES (7, 'neneko-mashiro', 'UC9o9D7U5O8V0A-zO0v7UeLw', 'Neneko Mashiro', '音々子ましろ', '네네코 마시로', 'active', false, '{"ja": ["音々子", "ましろ"], "ko": ["마시로", "시로", "밍대장", "밍"]}', NULL, NULL, 'Stellive', NULL, 'holodex', '4515b179f86b67b4981e16190817c580', NULL, '마시로', NULL, NULL, '{}', NULL);
INSERT INTO public.members (id, slug, channel_id, english_name, japanese_name, korean_name, status, is_graduated, aliases, photo, photo_updated_at, org, suborg, sync_source, chzzk_channel_id, twitch_user_id, short_korean_name, birthday, debut_date, units, official_link) VALUES (9, 'tenko-shibuki', 'UCYxLMfeX1CbMBll9MsGlzmw', 'Tenko Shibuki', '天鼓紫吹', '텐코 시부키', 'active', false, '{"ja": ["天鼓", "紫吹"], "ko": ["시부키", "부키", "북대장", "땡코 시부키"]}', NULL, NULL, 'Stellive', NULL, 'holodex', '64d76089fba26b180d9c9e48a32600d9', NULL, '시부키', NULL, NULL, '{}', NULL);
INSERT INTO public.members (id, slug, channel_id, english_name, japanese_name, korean_name, status, is_graduated, aliases, photo, photo_updated_at, org, suborg, sync_source, chzzk_channel_id, twitch_user_id, short_korean_name, birthday, debut_date, units, official_link) VALUES (11, 'tachibana-hinano', 'UCvUc0m317LWTTPZoBQV479A', 'Tachibana Hinano', '橘ひなの', '타치바나 히나노', 'active', false, '{"ja": ["橘ひなの", "ひなの"], "ko": ["타치바나 히나노", "히나노", "히나땅"]}', NULL, NULL, 'VSPO', NULL, 'manual', NULL, 'hinanotachiba7', '히나노', NULL, NULL, '{}', NULL);
INSERT INTO public.members (id, slug, channel_id, english_name, japanese_name, korean_name, status, is_graduated, aliases, photo, photo_updated_at, org, suborg, sync_source, chzzk_channel_id, twitch_user_id, short_korean_name, birthday, debut_date, units, official_link) VALUES (13, 'kaga-nazuna', 'UCiMG6VdScBabPhJ1ZtaVmbw', 'Kaga Nazuna', '花芽なずな', '카가 나즈나', 'active', false, '{"ja": ["花芽なずな", "なずな"], "ko": ["카가 나즈나", "나즈나"]}', NULL, NULL, 'VSPO', NULL, 'manual', NULL, 'nazunakaga', '나즈나', NULL, NULL, '{}', NULL);
INSERT INTO public.members (id, slug, channel_id, english_name, japanese_name, korean_name, status, is_graduated, aliases, photo, photo_updated_at, org, suborg, sync_source, chzzk_channel_id, twitch_user_id, short_korean_name, birthday, debut_date, units, official_link) VALUES (12, 'ichinose-uruha', 'UC5LyYg6cCA4yHEYvtUsir3g', 'Ichinose Uruha', '一ノ瀬うるは', '이치노세 우루하', 'active', false, '{"ja": ["一ノ瀬うるは", "うるは"], "ko": ["이치노세 우루하", "우루하"]}', NULL, NULL, 'VSPO', NULL, 'manual', NULL, 'uruhaichinose', '우루하', NULL, NULL, '{}', NULL);
INSERT INTO public.members (id, slug, channel_id, english_name, japanese_name, korean_name, status, is_graduated, aliases, photo, photo_updated_at, org, suborg, sync_source, chzzk_channel_id, twitch_user_id, short_korean_name, birthday, debut_date, units, official_link) VALUES (15, 'yakumo-beni', 'UCjXBuHmWkieBApgBhDuJMMQ', 'Yakumo Beni', '八雲べに', '야쿠모 베니', 'active', false, '{"ja": ["八雲べに", "べに"], "ko": ["야쿠모 베니", "베니"]}', NULL, NULL, 'VSPO', NULL, 'manual', NULL, 'yakumobeni', '베니', NULL, NULL, '{}', NULL);
INSERT INTO public.members (id, slug, channel_id, english_name, japanese_name, korean_name, status, is_graduated, aliases, photo, photo_updated_at, org, suborg, sync_source, chzzk_channel_id, twitch_user_id, short_korean_name, birthday, debut_date, units, official_link) VALUES (14, 'kaminari-qpi', 'UCMp55EbT_ZlqiMS3lCj01BQ', 'Kaminari Qpi', '神成きゅぴ', '카미나리 큐피', 'active', false, '{"ja": ["神成きゅぴ", "きゅぴ"], "ko": ["카미나리 큐피", "큐피"]}', NULL, NULL, 'VSPO', NULL, 'manual', NULL, 'kaminariqpi', '큐피', NULL, NULL, '{}', NULL);
INSERT INTO public.members (id, slug, channel_id, english_name, japanese_name, korean_name, status, is_graduated, aliases, photo, photo_updated_at, org, suborg, sync_source, chzzk_channel_id, twitch_user_id, short_korean_name, birthday, debut_date, units, official_link) VALUES (16, 'mekpark-achrora', 'UChpRPsAeSZn5DistGacR3iA', 'ACHRORA', 'ACHRORA', '아크로라', 'active', false, '{"ja": ["アクロラ", "ACHRORA"], "ko": ["아크로라", "ACHRORA", "멕파크", "mekPark"]}', NULL, NULL, 'mekPark', NULL, 'manual', NULL, NULL, NULL, NULL, NULL, '{}', NULL);
INSERT INTO public.members (id, slug, channel_id, english_name, japanese_name, korean_name, status, is_graduated, aliases, photo, photo_updated_at, org, suborg, sync_source, chzzk_channel_id, twitch_user_id, short_korean_name, birthday, debut_date, units, official_link) VALUES (17, 'mekpark-unit-b', 'UC3OH5FKQ3qtl4uRme_vZTgA', 'Unit B', 'UNIT B', '유닛 B', 'active', false, '{"ja": ["UNIT B", "宵凪ネオン", "玲銘ミラ", "清澄ライラ"], "ko": ["유닛비", "유닛 B", "UNIT B", "멕파크", "mekPark"]}', NULL, NULL, 'mekPark', NULL, 'manual', NULL, NULL, NULL, NULL, NULL, '{}', NULL);
INSERT INTO public.members (id, slug, channel_id, english_name, japanese_name, korean_name, status, is_graduated, aliases, photo, photo_updated_at, org, suborg, sync_source, chzzk_channel_id, twitch_user_id, short_korean_name, birthday, debut_date, units, official_link) VALUES (18, 'shigure-ui', 'UCt30jJgChL8qeT9VPadidSw', 'Shigure Ui', 'しぐれうい', '시구레 우이', 'active', false, '{"ja": ["しぐれうい", "ういママ", "うい"], "ko": ["시구레우이", "시구레 우이", "우이", "우이마마"]}', NULL, NULL, 'Hololive', NULL, 'manual', NULL, NULL, '우이', NULL, NULL, '{}', NULL);
INSERT INTO public.members (id, slug, channel_id, english_name, japanese_name, korean_name, status, is_graduated, aliases, photo, photo_updated_at, org, suborg, sync_source, chzzk_channel_id, twitch_user_id, short_korean_name, birthday, debut_date, units, official_link) VALUES (19, 'holoan-room', 'UCozx5csNhCx1wsVq3SZVkBQ', 'holoAN', NULL, '홀로아나', 'active', false, '{"ja": ["ホロアナ"], "ko": ["홀로아나"]}', NULL, NULL, 'Hololive', NULL, 'manual', NULL, NULL, '홀로아나', NULL, NULL, '{}', NULL);
INSERT INTO public.members (id, slug, channel_id, english_name, japanese_name, korean_name, status, is_graduated, aliases, photo, photo_updated_at, org, suborg, sync_source, chzzk_channel_id, twitch_user_id, short_korean_name, birthday, debut_date, units, official_link) VALUES (20, 'izuki-michiru', 'UCozx5csNhCx1wsVq3SZVkBQ', 'Izuki Michiru', '井月みちる', '이즈키 미치루', 'active', false, '{"ja": ["井月みちる", "みちる"], "ko": ["이즈키 미치루", "미치루"]}', NULL, NULL, 'Hololive', NULL, 'manual', NULL, NULL, '미치루', NULL, '2025-10-15', '{holoAN}', 'https://hololive.hololivepro.com/talents/izuki-michiru/');
INSERT INTO public.members (id, slug, channel_id, english_name, japanese_name, korean_name, status, is_graduated, aliases, photo, photo_updated_at, org, suborg, sync_source, chzzk_channel_id, twitch_user_id, short_korean_name, birthday, debut_date, units, official_link) VALUES (21, 'hanazono-sayaka', 'UCozx5csNhCx1wsVq3SZVkBQ', 'Hanazono Sayaka', '花園さやか', '하나조노 사야카', 'active', false, '{"ja": ["花園さやか", "さやか"], "ko": ["하나조노 사야카", "사야카"]}', NULL, NULL, 'Hololive', NULL, 'manual', NULL, NULL, '사야카', NULL, '2025-11-10', '{holoAN}', 'https://hololive.hololivepro.com/talents/hanazono-sayaka/');
INSERT INTO public.members (id, slug, channel_id, english_name, japanese_name, korean_name, status, is_graduated, aliases, photo, photo_updated_at, org, suborg, sync_source, chzzk_channel_id, twitch_user_id, short_korean_name, birthday, debut_date, units, official_link) VALUES (22, 'kazeshiro-yuki', 'UCozx5csNhCx1wsVq3SZVkBQ', 'Kazeshiro Yuki', '風白ゆき', '카제시로 유키', 'active', false, '{"ja": ["風白ゆき", "ゆき"], "ko": ["카제시로 유키", "유키"]}', NULL, NULL, 'Hololive', NULL, 'manual', NULL, NULL, '유키', NULL, '2025-12-30', '{holoAN}', 'https://hololive.hololivepro.com/talents/kazeshiro-yuki/');
INSERT INTO public.members (id, slug, channel_id, english_name, japanese_name, korean_name, status, is_graduated, aliases, photo, photo_updated_at, org, suborg, sync_source, chzzk_channel_id, twitch_user_id, short_korean_name, birthday, debut_date, units, official_link) VALUES (23, 'hyakuto-kyoko', 'UCSjQDxud2HkAO2DVD3lwxmw', 'Hyakuto Kyoko', '百灯キョーコ', '햐쿠토 쿄코', 'active', false, '{"ja": ["百灯キョーコ", "キョーコ", "ひゃくとうきょーこ"], "ko": ["햐쿠토 쿄코", "햐쿠토쿄코", "쿄코"]}', NULL, NULL, 'Hololive', NULL, 'manual', NULL, NULL, '쿄코', '2000-05-08', '2026-09-25', '{ASOBI★MAWARI-TAI!}', 'https://hololive.hololivepro.com/talents/hyakuto-kyoko/');
INSERT INTO public.members (id, slug, channel_id, english_name, japanese_name, korean_name, status, is_graduated, aliases, photo, photo_updated_at, org, suborg, sync_source, chzzk_channel_id, twitch_user_id, short_korean_name, birthday, debut_date, units, official_link) VALUES (24, 'achichi-mela', 'UC8eitCE9Z6EwUCs-VUi1blg', 'Achichi Mela', '熱千めら', '아치치 메라', 'active', false, '{"ja": ["熱千めら", "めら", "あちちめら"], "ko": ["아치치 메라", "아치치메라", "메라"]}', NULL, NULL, 'Hololive', NULL, 'manual', NULL, NULL, '메라', '2000-04-16', '2026-09-24', '{ASOBI★MAWARI-TAI!}', 'https://hololive.hololivepro.com/talents/achichi-mela/');
INSERT INTO public.members (id, slug, channel_id, english_name, japanese_name, korean_name, status, is_graduated, aliases, photo, photo_updated_at, org, suborg, sync_source, chzzk_channel_id, twitch_user_id, short_korean_name, birthday, debut_date, units, official_link) VALUES (26, 'sorashina-sopia', 'UCROQtXcp2loQEmvpe5rhJzQ', 'Sorashina Sopia', '宙科そぴあ', '소라시나 소피아', 'active', false, '{"ja": ["宙科そぴあ", "そぴあ", "そらしなそぴあ"], "ko": ["소라시나 소피아", "소라시나소피아", "소피아"]}', NULL, NULL, 'Hololive', NULL, 'manual', NULL, NULL, '소피아', '2000-06-13', '2026-09-24', '{ASOBI★MAWARI-TAI!}', 'https://hololive.hololivepro.com/talents/sorashina-sopia/');
INSERT INTO public.members (id, slug, channel_id, english_name, japanese_name, korean_name, status, is_graduated, aliases, photo, photo_updated_at, org, suborg, sync_source, chzzk_channel_id, twitch_user_id, short_korean_name, birthday, debut_date, units, official_link) VALUES (25, 'suzuna-tsuzuri', 'UCy9mgxB8pn2C4aNK_MPthDQ', 'Suzuna Tsuzuri', '鈴鳴つづり', '스즈나 츠즈리', 'active', false, '{"ja": ["鈴鳴つづり", "つづり", "すずなつづり", "つーちゃん"], "ko": ["스즈나 츠즈리", "스즈나츠즈리", "츠즈리"]}', NULL, NULL, 'Hololive', NULL, 'manual', NULL, NULL, '츠즈리', '2000-06-28', '2026-09-25', '{ASOBI★MAWARI-TAI!}', 'https://hololive.hololivepro.com/talents/suzuna-tsuzuri/');
INSERT INTO public.members (id, slug, channel_id, english_name, japanese_name, korean_name, status, is_graduated, aliases, photo, photo_updated_at, org, suborg, sync_source, chzzk_channel_id, twitch_user_id, short_korean_name, birthday, debut_date, units, official_link) VALUES (27, 'asobi-mawaritai', 'UCAHwWUotyS3l2qBetFDsjgQ', 'ASOBI★MAWARI-TAI!', 'アソビ★まわり隊！', '아소비★마와리타이!', 'active', false, '{"ja": ["アソビ★まわり隊！", "アソビまわり隊", "アソビ隊"], "ko": ["아소비", "아소비 마와리타이", "아소비마와리타이", "아소비★마와리타이!"]}', NULL, NULL, 'Hololive', NULL, 'manual', NULL, NULL, '아소비', NULL, NULL, '{ASOBI★MAWARI-TAI!}', 'https://hololive.hololivepro.com/special/22482/');

INSERT INTO public.message_strings (id, namespace, key, value, created_at, updated_at) VALUES (1, 'org', 'Hololive', 'Holo', '2000-01-01 00:00:00+00', '2000-01-01 00:00:00+00');
INSERT INTO public.message_strings (id, namespace, key, value, created_at, updated_at) VALUES (2, 'org', 'Nijisanji', '니지산지', '2000-01-01 00:00:00+00', '2000-01-01 00:00:00+00');
INSERT INTO public.message_strings (id, namespace, key, value, created_at, updated_at) VALUES (3, 'org', 'Independents', '개인세', '2000-01-01 00:00:00+00', '2000-01-01 00:00:00+00');
INSERT INTO public.message_strings (id, namespace, key, value, created_at, updated_at) VALUES (4, 'org', 'Stellive', '스텔라이브', '2000-01-01 00:00:00+00', '2000-01-01 00:00:00+00');
INSERT INTO public.message_strings (id, namespace, key, value, created_at, updated_at) VALUES (5, 'alarmtype', 'LIVE', '방송', '2000-01-01 00:00:00+00', '2000-01-01 00:00:00+00');
INSERT INTO public.message_strings (id, namespace, key, value, created_at, updated_at) VALUES (6, 'alarmtype', 'COMMUNITY', '커뮤니티', '2000-01-01 00:00:00+00', '2000-01-01 00:00:00+00');
INSERT INTO public.message_strings (id, namespace, key, value, created_at, updated_at) VALUES (7, 'alarmtype', 'SHORTS', '쇼츠', '2000-01-01 00:00:00+00', '2000-01-01 00:00:00+00');
INSERT INTO public.message_strings (id, namespace, key, value, created_at, updated_at) VALUES (8, 'alarmtype', 'BIRTHDAY', '생일', '2000-01-01 00:00:00+00', '2000-01-01 00:00:00+00');
INSERT INTO public.message_strings (id, namespace, key, value, created_at, updated_at) VALUES (9, 'alarmtype', 'ANNIVERSARY', '주년', '2000-01-01 00:00:00+00', '2000-01-01 00:00:00+00');
INSERT INTO public.message_strings (id, namespace, key, value, created_at, updated_at) VALUES (10, 'alarmtype', 'ALL', '전체', '2000-01-01 00:00:00+00', '2000-01-01 00:00:00+00');
INSERT INTO public.message_strings (id, namespace, key, value, created_at, updated_at) VALUES (17, 'social', '歌の再生リスト', '음악 플레이리스트', '2000-01-01 00:00:00+00', '2000-01-01 00:00:00+00');
INSERT INTO public.message_strings (id, namespace, key, value, created_at, updated_at) VALUES (18, 'social', '公式グッズ', '공식 굿즈', '2000-01-01 00:00:00+00', '2000-01-01 00:00:00+00');
INSERT INTO public.message_strings (id, namespace, key, value, created_at, updated_at) VALUES (19, 'social', 'オフィシャルグッズ', '공식 굿즈', '2000-01-01 00:00:00+00', '2000-01-01 00:00:00+00');
INSERT INTO public.message_strings (id, namespace, key, value, created_at, updated_at) VALUES (20, 'misc', 'vtuber_fallback', 'VTuber', '2000-01-01 00:00:00+00', '2000-01-01 00:00:00+00');
INSERT INTO public.message_strings (id, namespace, key, value, created_at, updated_at) VALUES (21, 'misc', 'chzzk_title', '치지직 라이브', '2000-01-01 00:00:00+00', '2000-01-01 00:00:00+00');
INSERT INTO public.message_strings (id, namespace, key, value, created_at, updated_at) VALUES (22, 'error', 'no_member_info_found', '❌ 등록된 멤버 정보를 찾을 수 없습니다.', '2000-01-01 00:00:00+00', '2000-01-01 00:00:00+00');
INSERT INTO public.message_strings (id, namespace, key, value, created_at, updated_at) VALUES (67, 'misc', 'time_unknown', '시간 미정', '2000-01-01 00:00:00+00', '2000-01-01 00:00:00+00');
INSERT INTO public.message_strings (id, namespace, key, value, created_at, updated_at) VALUES (69, 'misc', 'alarm_no_title', '제목 없음', '2000-01-01 00:00:00+00', '2000-01-01 00:00:00+00');
INSERT INTO public.message_strings (id, namespace, key, value, created_at, updated_at) VALUES (70, 'misc', 'alarm_no_stream', '방송 정보 없음', '2000-01-01 00:00:00+00', '2000-01-01 00:00:00+00');
INSERT INTO public.message_strings (id, namespace, key, value, created_at, updated_at) VALUES (74, 'calendar', 'day', '%d월 %d일', '2000-01-01 00:00:00+00', '2000-01-01 00:00:00+00');
INSERT INTO public.message_strings (id, namespace, key, value, created_at, updated_at) VALUES (71, 'calendar', 'header_month', '%d년 %d월 기념일', '2000-01-01 00:00:00+00', '2000-01-01 00:00:00+00');
INSERT INTO public.message_strings (id, namespace, key, value, created_at, updated_at) VALUES (72, 'calendar', 'summary', '총 %d건 · 생일 %d · 데뷔주년 %d', '2000-01-01 00:00:00+00', '2000-01-01 00:00:00+00');
INSERT INTO public.message_strings (id, namespace, key, value, created_at, updated_at) VALUES (73, 'calendar', 'empty', '등록된 기념일이 없습니다.', '2000-01-01 00:00:00+00', '2000-01-01 00:00:00+00');
INSERT INTO public.message_strings (id, namespace, key, value, created_at, updated_at) VALUES (75, 'calendar', 'badge_birthday', '생일', '2000-01-01 00:00:00+00', '2000-01-01 00:00:00+00');
INSERT INTO public.message_strings (id, namespace, key, value, created_at, updated_at) VALUES (76, 'calendar', 'badge_anniversary', '데뷔 %d주년', '2000-01-01 00:00:00+00', '2000-01-01 00:00:00+00');
INSERT INTO public.message_strings (id, namespace, key, value, created_at, updated_at) VALUES (77, 'calendar', 'unknown', '알 수 없음', '2000-01-01 00:00:00+00', '2000-01-01 00:00:00+00');
INSERT INTO public.message_strings (id, namespace, key, value, created_at, updated_at) VALUES (23, 'error', 'cannot_display_member_info', '❌ 멤버 정보를 표시할 수 없습니다.', '2000-01-01 00:00:00+00', '2000-01-01 00:00:00+00');
INSERT INTO public.message_strings (id, namespace, key, value, created_at, updated_at) VALUES (24, 'error', 'member_profile_load_failed', '❌ 프로필을 불러오는 중 오류가 발생했습니다.', '2000-01-01 00:00:00+00', '2000-01-01 00:00:00+00');
INSERT INTO public.message_strings (id, namespace, key, value, created_at, updated_at) VALUES (25, 'error', 'member_profile_build_failed', '❌ 프로필을 구성하지 못했습니다.', '2000-01-01 00:00:00+00', '2000-01-01 00:00:00+00');
INSERT INTO public.message_strings (id, namespace, key, value, created_at, updated_at) VALUES (26, 'error', 'graduated_member_blocked', '⚠️ 졸업한 멤버입니다.', '2000-01-01 00:00:00+00', '2000-01-01 00:00:00+00');
INSERT INTO public.message_strings (id, namespace, key, value, created_at, updated_at) VALUES (27, 'error', 'alarm_service_not_initialized', '❌ 알람 서비스가 초기화되지 않았습니다.', '2000-01-01 00:00:00+00', '2000-01-01 00:00:00+00');
INSERT INTO public.message_strings (id, namespace, key, value, created_at, updated_at) VALUES (28, 'error', 'alarm_add_failed', '❌ 알람 설정 중 오류가 발생했습니다.', '2000-01-01 00:00:00+00', '2000-01-01 00:00:00+00');
INSERT INTO public.message_strings (id, namespace, key, value, created_at, updated_at) VALUES (29, 'error', 'alarm_remove_failed', '❌ 알람 제거 중 오류가 발생했습니다.', '2000-01-01 00:00:00+00', '2000-01-01 00:00:00+00');
INSERT INTO public.message_strings (id, namespace, key, value, created_at, updated_at) VALUES (30, 'error', 'alarm_list_failed', '❌ 알람 목록 조회 중 오류가 발생했습니다.', '2000-01-01 00:00:00+00', '2000-01-01 00:00:00+00');
INSERT INTO public.message_strings (id, namespace, key, value, created_at, updated_at) VALUES (31, 'error', 'alarm_clear_failed', '❌ 알람 초기화 중 오류가 발생했습니다.', '2000-01-01 00:00:00+00', '2000-01-01 00:00:00+00');
INSERT INTO public.message_strings (id, namespace, key, value, created_at, updated_at) VALUES (32, 'error', 'alarm_need_member_name_add', '❌ 멤버 이름을 입력해주세요.
예) !알람 추가 페코라', '2000-01-01 00:00:00+00', '2000-01-01 00:00:00+00');
INSERT INTO public.message_strings (id, namespace, key, value, created_at, updated_at) VALUES (33, 'error', 'alarm_need_member_name_remove', '❌ 멤버 이름을 입력해주세요.
예) !알람 제거 페코라', '2000-01-01 00:00:00+00', '2000-01-01 00:00:00+00');
INSERT INTO public.message_strings (id, namespace, key, value, created_at, updated_at) VALUES (34, 'error', 'invalid_alarm_usage', '❌ 지원하지 않는 알람 명령입니다.
예) !알람 추가 페코라', '2000-01-01 00:00:00+00', '2000-01-01 00:00:00+00');
INSERT INTO public.message_strings (id, namespace, key, value, created_at, updated_at) VALUES (35, 'error', 'live_stream_query_failed', '❌ 라이브 조회 중 오류가 발생했습니다.', '2000-01-01 00:00:00+00', '2000-01-01 00:00:00+00');
INSERT INTO public.message_strings (id, namespace, key, value, created_at, updated_at) VALUES (36, 'error', 'upcoming_stream_query_failed', '❌ 예정 방송 조회 중 오류가 발생했습니다.', '2000-01-01 00:00:00+00', '2000-01-01 00:00:00+00');
INSERT INTO public.message_strings (id, namespace, key, value, created_at, updated_at) VALUES (37, 'error', 'schedule_query_failed', '❌ 일정 조회 중 오류가 발생했습니다.', '2000-01-01 00:00:00+00', '2000-01-01 00:00:00+00');
INSERT INTO public.message_strings (id, namespace, key, value, created_at, updated_at) VALUES (38, 'error', 'schedule_need_member_name', '❌ 멤버 이름을 입력해주세요.
예) !일정 페코라', '2000-01-01 00:00:00+00', '2000-01-01 00:00:00+00');
INSERT INTO public.message_strings (id, namespace, key, value, created_at, updated_at) VALUES (45, 'error', 'calendar_query_failed', '❌ 기념일 조회 중 오류가 발생했습니다.', '2000-01-01 00:00:00+00', '2000-01-01 00:00:00+00');
INSERT INTO public.message_strings (id, namespace, key, value, created_at, updated_at) VALUES (53, 'error', 'unknown_command', '❌ 알 수 없는 명령입니다.
!도움말에서 사용 가능한 명령을 확인할 수 있습니다.', '2000-01-01 00:00:00+00', '2000-01-01 00:00:00+00');
INSERT INTO public.message_strings (id, namespace, key, value, created_at, updated_at) VALUES (56, 'error', 'iris_connection_failed', '❌ 서버 연결에 실패했습니다. 잠시 후 다시 시도해주세요.', '2000-01-01 00:00:00+00', '2000-01-01 00:00:00+00');
INSERT INTO public.message_strings (id, namespace, key, value, created_at, updated_at) VALUES (57, 'error', 'command_processing_failed', '❌ 명령 처리 중 오류가 발생했습니다.', '2000-01-01 00:00:00+00', '2000-01-01 00:00:00+00');
INSERT INTO public.message_strings (id, namespace, key, value, created_at, updated_at) VALUES (66, 'notify', 'graduated_member_warning', '⚠️ 졸업한 멤버입니다.

', '2000-01-01 00:00:00+00', '2000-01-01 00:00:00+00');
INSERT INTO public.message_strings (id, namespace, key, value, created_at, updated_at) VALUES (123, 'timefmt', 'stream_time_days', '%s (%d일 후)', '2000-01-01 00:00:00+00', '2000-01-01 00:00:00+00');
INSERT INTO public.message_strings (id, namespace, key, value, created_at, updated_at) VALUES (124, 'timefmt', 'stream_time_hours_minutes', '%s (%d시간 %d분 후)', '2000-01-01 00:00:00+00', '2000-01-01 00:00:00+00');
INSERT INTO public.message_strings (id, namespace, key, value, created_at, updated_at) VALUES (125, 'timefmt', 'stream_time_minutes', '%s (%d분 후)', '2000-01-01 00:00:00+00', '2000-01-01 00:00:00+00');
INSERT INTO public.message_strings (id, namespace, key, value, created_at, updated_at) VALUES (126, 'timefmt', 'relative_days', '%d일 후', '2000-01-01 00:00:00+00', '2000-01-01 00:00:00+00');
INSERT INTO public.message_strings (id, namespace, key, value, created_at, updated_at) VALUES (127, 'timefmt', 'relative_hours_minutes', '%d시간 %d분 후', '2000-01-01 00:00:00+00', '2000-01-01 00:00:00+00');
INSERT INTO public.message_strings (id, namespace, key, value, created_at, updated_at) VALUES (128, 'timefmt', 'relative_minutes', '%d분 후', '2000-01-01 00:00:00+00', '2000-01-01 00:00:00+00');
INSERT INTO public.message_strings (id, namespace, key, value, created_at, updated_at) VALUES (129, 'karing', 'alarm_title_prelive', '방송 %d분 전 알림', '2000-01-01 00:00:00+00', '2000-01-01 00:00:00+00');
INSERT INTO public.message_strings (id, namespace, key, value, created_at, updated_at) VALUES (130, 'karing', 'alarm_title_live', '라이브 시작', '2000-01-01 00:00:00+00', '2000-01-01 00:00:00+00');
INSERT INTO public.message_strings (id, namespace, key, value, created_at, updated_at) VALUES (131, 'karing', 'time_left_prelive', '%d분 후 시작', '2000-01-01 00:00:00+00', '2000-01-01 00:00:00+00');
INSERT INTO public.message_strings (id, namespace, key, value, created_at, updated_at) VALUES (132, 'karing', 'time_left_live', '지금 시작', '2000-01-01 00:00:00+00', '2000-01-01 00:00:00+00');
INSERT INTO public.message_strings (id, namespace, key, value, created_at, updated_at) VALUES (133, 'karing', 'outbox_title_community', '커뮤니티 알림', '2000-01-01 00:00:00+00', '2000-01-01 00:00:00+00');
INSERT INTO public.message_strings (id, namespace, key, value, created_at, updated_at) VALUES (134, 'karing', 'outbox_time_community', '새 커뮤니티', '2000-01-01 00:00:00+00', '2000-01-01 00:00:00+00');
INSERT INTO public.message_strings (id, namespace, key, value, created_at, updated_at) VALUES (135, 'karing', 'outbox_title_shorts', '쇼츠 알림', '2000-01-01 00:00:00+00', '2000-01-01 00:00:00+00');
INSERT INTO public.message_strings (id, namespace, key, value, created_at, updated_at) VALUES (136, 'karing', 'outbox_time_shorts', '새 쇼츠', '2000-01-01 00:00:00+00', '2000-01-01 00:00:00+00');
INSERT INTO public.message_strings (id, namespace, key, value, created_at, updated_at) VALUES (137, 'karing', 'outbox_title_video', '새 영상', '2000-01-01 00:00:00+00', '2000-01-01 00:00:00+00');
INSERT INTO public.message_strings (id, namespace, key, value, created_at, updated_at) VALUES (138, 'karing', 'outbox_time_video', '새 영상', '2000-01-01 00:00:00+00', '2000-01-01 00:00:00+00');
INSERT INTO public.message_strings (id, namespace, key, value, created_at, updated_at) VALUES (139, 'karing', 'outbox_title_live', '방송 알림', '2000-01-01 00:00:00+00', '2000-01-01 00:00:00+00');
INSERT INTO public.message_strings (id, namespace, key, value, created_at, updated_at) VALUES (140, 'karing', 'outbox_time_live', '방송 알림', '2000-01-01 00:00:00+00', '2000-01-01 00:00:00+00');
INSERT INTO public.message_strings (id, namespace, key, value, created_at, updated_at) VALUES (141, 'karing', 'title_fallback', '알림', '2000-01-01 00:00:00+00', '2000-01-01 00:00:00+00');
INSERT INTO public.message_strings (id, namespace, key, value, created_at, updated_at) VALUES (142, 'karing', 'time_fallback', '새 알림', '2000-01-01 00:00:00+00', '2000-01-01 00:00:00+00');
INSERT INTO public.message_strings (id, namespace, key, value, created_at, updated_at) VALUES (143, 'karing', 'count_suffix', '%s · %d건', '2000-01-01 00:00:00+00', '2000-01-01 00:00:00+00');
INSERT INTO public.message_strings (id, namespace, key, value, created_at, updated_at) VALUES (144, 'karing', 'item_title_community_fallback', '커뮤니티 알림', '2000-01-01 00:00:00+00', '2000-01-01 00:00:00+00');
INSERT INTO public.message_strings (id, namespace, key, value, created_at, updated_at) VALUES (145, 'karing', 'status_community', '커뮤니티', '2000-01-01 00:00:00+00', '2000-01-01 00:00:00+00');
INSERT INTO public.message_strings (id, namespace, key, value, created_at, updated_at) VALUES (146, 'karing', 'status_shorts', '쇼츠', '2000-01-01 00:00:00+00', '2000-01-01 00:00:00+00');
INSERT INTO public.message_strings (id, namespace, key, value, created_at, updated_at) VALUES (147, 'karing', 'status_video', '새 영상', '2000-01-01 00:00:00+00', '2000-01-01 00:00:00+00');
INSERT INTO public.message_strings (id, namespace, key, value, created_at, updated_at) VALUES (148, 'karing', 'status_fallback', '알림', '2000-01-01 00:00:00+00', '2000-01-01 00:00:00+00');
INSERT INTO public.message_strings (id, namespace, key, value, created_at, updated_at) VALUES (149, 'calendar', 'overflow_footer', '외 %d건 생략', '2000-01-01 00:00:00+00', '2000-01-01 00:00:00+00');
INSERT INTO public.message_strings (id, namespace, key, value, created_at, updated_at) VALUES (150, 'livecard', 'header', '현재 라이브', '2000-01-01 00:00:00+00', '2000-01-01 00:00:00+00');
INSERT INTO public.message_strings (id, namespace, key, value, created_at, updated_at) VALUES (151, 'livecard', 'summary', '총 %d건', '2000-01-01 00:00:00+00', '2000-01-01 00:00:00+00');
INSERT INTO public.message_strings (id, namespace, key, value, created_at, updated_at) VALUES (152, 'livecard', 'badge_chzzk', '치지직', '2000-01-01 00:00:00+00', '2000-01-01 00:00:00+00');
INSERT INTO public.message_strings (id, namespace, key, value, created_at, updated_at) VALUES (153, 'livecard', 'overflow_footer', '외 %d건 생략', '2000-01-01 00:00:00+00', '2000-01-01 00:00:00+00');
INSERT INTO public.message_strings (id, namespace, key, value, created_at, updated_at) VALUES (154, 'profilecard', 'badge_graduated', '졸업', '2000-01-01 00:00:00+00', '2000-01-01 00:00:00+00');
INSERT INTO public.message_strings (id, namespace, key, value, created_at, updated_at) VALUES (155, 'rankcard', 'header', '구독자 증가 순위', '2000-01-01 00:00:00+00', '2000-01-01 00:00:00+00');
INSERT INTO public.message_strings (id, namespace, key, value, created_at, updated_at) VALUES (156, 'rankcard', 'summary', '%s · 상위 %d', '2000-01-01 00:00:00+00', '2000-01-01 00:00:00+00');
INSERT INTO public.message_strings (id, namespace, key, value, created_at, updated_at) VALUES (157, 'rankcard', 'total', '구독자 %s', '2000-01-01 00:00:00+00', '2000-01-01 00:00:00+00');
INSERT INTO public.message_strings (id, namespace, key, value, created_at, updated_at) VALUES (158, 'karing', 'alarm_title_prelive_premiere', '선행공개 %d분 전 알림', '2000-01-01 00:00:00+00', '2000-01-01 00:00:00+00');
INSERT INTO public.message_strings (id, namespace, key, value, created_at, updated_at) VALUES (159, 'karing', 'alarm_title_live_premiere', '선행공개 시작', '2000-01-01 00:00:00+00', '2000-01-01 00:00:00+00');
INSERT INTO public.message_strings (id, namespace, key, value, created_at, updated_at) VALUES (160, 'karing', 'outbox_title_video_premiere', '%d분 후 공개 예정', '2026-11-09 05:14:20.71582+00', '2026-11-09 05:14:20.71582+00');
INSERT INTO public.message_strings (id, namespace, key, value, created_at, updated_at) VALUES (161, 'karing', 'outbox_time_video_premiere', '%d분 후 공개', '2026-11-09 05:14:20.71582+00', '2026-11-09 05:14:20.71582+00');
INSERT INTO public.message_strings (id, namespace, key, value, created_at, updated_at) VALUES (162, 'karing', 'status_video_premiere', '최초공개', '2026-11-09 05:14:20.71582+00', '2026-11-09 05:14:20.71582+00');
INSERT INTO public.message_strings (id, namespace, key, value, created_at, updated_at) VALUES (163, 'error', 'schedule_poster_need_member_name', '❌ 멤버 이름을 입력해주세요.
예) !스케쥴 소피아', transaction_timestamp(), transaction_timestamp());
INSERT INTO public.message_strings (id, namespace, key, value, created_at, updated_at) VALUES (164, 'error', 'schedule_poster_query_failed', '❌ 일정 포스터 조회 중 오류가 발생했습니다.', transaction_timestamp(), transaction_timestamp());
INSERT INTO public.message_strings (id, namespace, key, value, created_at, updated_at) VALUES (165, 'misc', 'schedule_poster_not_found', '이번 주 일정표가 아직 없습니다.', transaction_timestamp(), transaction_timestamp());
INSERT INTO public.message_strings (id, namespace, key, value, created_at, updated_at) VALUES (166, 'error', 'command_rate_limited', '방송 조회 요청이 너무 많습니다. 잠시 후 다시 시도해 주세요.', transaction_timestamp(), transaction_timestamp());
INSERT INTO public.message_strings (id, namespace, key, value, created_at, updated_at) VALUES (167, 'error', 'broadcast_history_query_failed', '방송 이력 조회 중 오류가 발생했습니다.', transaction_timestamp(), transaction_timestamp());
INSERT INTO public.message_strings (id, namespace, key, value, created_at, updated_at) VALUES (168, 'error', 'broadcast_time_query_failed', '방송 시간 조회 중 오류가 발생했습니다.', transaction_timestamp(), transaction_timestamp());
INSERT INTO public.message_strings (id, namespace, key, value, created_at, updated_at) VALUES (169, 'error', 'broadcast_type_unknown', '알 수 없는 방송 타입입니다. 사용 가능: 게임, 잡담, 노래, ASMR, 멤버십, 이벤트, 경마, 동시시청, 뉴스, 기타, 미분류', transaction_timestamp(), transaction_timestamp());
INSERT INTO public.message_strings (id, namespace, key, value, created_at, updated_at) VALUES (170, 'error', 'broadcast_thumbnail_usage', '사용법: 방송이력 썸네일 <video_id>', transaction_timestamp(), transaction_timestamp());
INSERT INTO public.message_strings (id, namespace, key, value, created_at, updated_at) VALUES (171, 'error', 'broadcast_thumbnail_not_found', '종료된 방송 이력에서 해당 video_id를 찾지 못했습니다.', transaction_timestamp(), transaction_timestamp());
INSERT INTO public.message_strings (id, namespace, key, value, created_at, updated_at) VALUES (172, 'error', 'broadcast_thumbnail_download_failed', '고화질 썸네일을 다운로드하지 못했습니다.', transaction_timestamp(), transaction_timestamp());

INSERT INTO public.notification_templates (id, template_key, channel_id, body, created_at, updated_at, row_version, format_variant) VALUES (51, 'ALARM_DISPATCH_NOTIFICATION', NULL, '{% if is_starting %}🔴 {{ member_name|displayline|mdsafe }} {% if is_premiere %}선행공개{% else %}방송{% endif %} 시작{% elif is_scheduled %}⏰ {{ member_name|displayline|mdsafe }} {% if is_premiere %}선행공개{% else %}방송{% endif %} 예정{% else %}⏰ {{ member_name|displayline|mdsafe }} {% if is_premiere %}선행공개{% else %}방송{% endif %} {{ minutes_until }}분 전{% endif %}
{%- if title|trim %}
{{ "\u200b" }}{{ title|displayline|truncate(64)|mdsafe }}
{%- endif %}
{%- if collab_members %}
콜라보: {{ collab_members|displayline|mdsafe }}
{%- endif %}
{%- if schedule_message %}
{{ "\u200b" }}{{ schedule_message|mdsafe|replace("\r\n", "\n")|replace("\n", "\n\u200b") }}
{%- endif %}
{%- if url %}
{% with link = url|trustedlink %}{% if link %}{{ link }}{% else %}{{ "\u200b" }}{{ url|replace("\n", " ")|replace("\r", " ")|mdsafe }}{% endif %}{% endwith %}
{%- endif %}', '2000-01-01 00:00:00+00', '2026-11-09 05:16:49.286172+00', 5, 'plain');
INSERT INTO public.notification_templates (id, template_key, channel_id, body, created_at, updated_at, row_version, format_variant) VALUES (17, 'CMD_ALARM_REMOVED', NULL, '{%- if removed -%}
✅ {{ member_name|displayline|mdsafe }} 알람을 해제했습니다.
{%- else -%}
ℹ️ {{ member_name|displayline|mdsafe }} 알람이 설정되어 있지 않습니다.
{%- endif -%}', '2000-01-01 00:00:00+00', '2026-11-09 05:16:42.774308+00', 4, 'plain');
INSERT INTO public.notification_templates (id, template_key, channel_id, body, created_at, updated_at, row_version, format_variant) VALUES (171, 'CMD_ALARM_REMOVED', NULL, '{%- if removed -%}
✅ {% with line = member_name|displayline %}{% if line %}**{{ line|mdsafe }}**{% endif %}{% endwith %} 알람을 해제했습니다.
{%- else -%}
ℹ️ {% with line = member_name|displayline %}{% if line %}**{{ line|mdsafe }}**{% endif %}{% endwith %} 알람이 설정되어 있지 않습니다.
{%- endif -%}', '2026-11-09 05:16:42.774308+00', '2026-11-09 05:16:42.774308+00', 2, 'richtext');
INSERT INTO public.notification_templates (id, template_key, channel_id, body, created_at, updated_at, row_version, format_variant) VALUES (182, 'ALARM_DISPATCH_NOTIFICATION', NULL, '{% if is_starting %}🔴 {% with line = member_name|displayline %}{% if line %}**{{ line|mdsafe }}**{% endif %}{% endwith %} {% if is_premiere %}선행공개{% else %}방송{% endif %} 시작{% elif is_scheduled %}⏰ {% with line = member_name|displayline %}{% if line %}**{{ line|mdsafe }}**{% endif %}{% endwith %} {% if is_premiere %}선행공개{% else %}방송{% endif %} 예정{% else %}⏰ {% with line = member_name|displayline %}{% if line %}**{{ line|mdsafe }}**{% endif %}{% endwith %} {% if is_premiere %}선행공개{% else %}방송{% endif %} {{ minutes_until }}분 전{% endif %}
{%- with line = title|displayline %}{% if line %}
{{ line|truncate(64)|mdsafe }}
{%- endif %}{% endwith %}
{%- if collab_members %}
콜라보: {{ collab_members|displayline|mdsafe }}
{%- endif %}
{%- if schedule_message %}
{{ schedule_message|mdsafe|replace("\r\n", "\n") }}
{%- endif %}
{%- if url %}
{% with link = url|trustedlink %}{% if link %}{{ link }}{% else %}{{ url|replace("\n", " ")|replace("\r", " ")|mdsafe }}{% endif %}{% endwith %}
{%- endif %}', '2026-11-09 05:16:42.774308+00', '2026-11-09 05:16:49.286172+00', 3, 'richtext');
INSERT INTO public.notification_templates (id, template_key, channel_id, body, created_at, updated_at, row_version, format_variant) VALUES (52, 'ALARM_DISPATCH_NOTIFICATION_GROUP', NULL, '{% if is_starting %}🔴 {% if all_premiere %}선행공개{% else %}방송{% endif %} 시작{% else %}⏰ {% if all_premiere %}선행공개{% else %}방송{% endif %} {{ minutes_until }}분 전{% endif %} · {{ entries|length }}개
{%- set names = namespace(value=0) %}
{%- for item in entries %}{% with line = item.member_name|displayline %}{% if line %}{% if names.value %} · {% else %}
{{ "\u200b" }}{% endif %}{{ line|mdsafe }}{% set names.value = names.value + 1 %}{% endif %}{% endwith %}{% endfor %}
{%- for entry in entries %}
{% if loop.index0 > 0 %}──────────{% endif %}
{{ loop.index }} · {% with line = entry.member_name|displayline %}{% if line %}{{ line|mdsafe }} · {% endif %}{% endwith %}{% if entry.is_starting %}{% if entry.is_premiere %}선행공개{% else %}방송{% endif %} 시작{% elif entry.is_scheduled %}{% if entry.is_premiere %}선행공개{% else %}방송{% endif %} 예정{% else %}{% if entry.is_premiere %}선행공개{% else %}방송{% endif %} {{ entry.minutes_until }}분 전{% endif %}
{%- if entry.title|trim %}
{{ "\u200b" }}{{ entry.title|displayline|truncate(64)|mdsafe }}
{%- endif %}
{%- if entry.collab_members %}
콜라보: {{ entry.collab_members|displayline|mdsafe }}
{%- endif %}
{%- if entry.schedule_message %}
{{ "\u200b" }}{{ entry.schedule_message|mdsafe|replace("\r\n", "\n")|replace("\n", "\n\u200b") }}
{%- endif %}
{%- if entry.url %}
{% with link = entry.url|trustedlink %}{% if link %}{{ link }}{% else %}{{ "\u200b" }}{{ entry.url|replace("\n", " ")|replace("\r", " ")|mdsafe }}{% endif %}{% endwith %}
{%- endif %}
{%- endfor %}', '2000-01-01 00:00:00+00', '2026-11-09 05:16:49.286172+00', 6, 'plain');
INSERT INTO public.notification_templates (id, template_key, channel_id, body, created_at, updated_at, row_version, format_variant) VALUES (183, 'ALARM_DISPATCH_NOTIFICATION_GROUP', NULL, '{% if is_starting %}🔴 **{% if all_premiere %}선행공개{% else %}방송{% endif %} 시작**{% else %}⏰ **{% if all_premiere %}선행공개{% else %}방송{% endif %} {{ minutes_until }}분 전**{% endif %} · {{ entries|length }}개
{%- set names = namespace(value=0) %}
{%- for item in entries %}{% with line = item.member_name|displayline %}{% if line %}{% if names.value %} · {% else %}
{% endif %}{{ line|mdsafe }}{% set names.value = names.value + 1 %}{% endif %}{% endwith %}{% endfor %}
{%- for entry in entries %}
{% if loop.index0 > 0 %}──────────{% endif %}
{% with line = entry.member_name|displayline %}{% if line %}**{{ line|mdsafe }}** · {% endif %}{% endwith %}{% if entry.is_starting %}{% if entry.is_premiere %}선행공개{% else %}방송{% endif %} 시작{% elif entry.is_scheduled %}{% if entry.is_premiere %}선행공개{% else %}방송{% endif %} 예정{% else %}{% if entry.is_premiere %}선행공개{% else %}방송{% endif %} {{ entry.minutes_until }}분 전{% endif %}
{%- with line = entry.title|displayline %}{% if line %}
{{ line|truncate(64)|mdsafe }}
{%- endif %}{% endwith %}
{%- if entry.collab_members %}
콜라보: {{ entry.collab_members|displayline|mdsafe }}
{%- endif %}
{%- if entry.schedule_message %}
{{ entry.schedule_message|mdsafe|replace("\r\n", "\n") }}
{%- endif %}
{%- if entry.url %}
{% with link = entry.url|trustedlink %}{% if link %}{{ link }}{% else %}{{ entry.url|replace("\n", " ")|replace("\r", " ")|mdsafe }}{% endif %}{% endwith %}
{%- endif %}
{%- endfor %}', '2026-11-09 05:16:42.774308+00', '2026-11-09 05:16:49.286172+00', 4, 'richtext');
INSERT INTO public.notification_templates (id, template_key, channel_id, body, created_at, updated_at, row_version, format_variant) VALUES (49, 'CELEBRATION_ANNIVERSARY', NULL, '🎉 {{ member_name|displayline|mdsafe }} 데뷔 {{ years }}주년 축하합니다!{% if channel_id %}
https://youtube.com/channel/{{ channel_id }}{% endif %}', '2000-01-01 00:00:00+00', '2026-11-09 05:16:42.774308+00', 4, 'plain');
INSERT INTO public.notification_templates (id, template_key, channel_id, body, created_at, updated_at, row_version, format_variant) VALUES (175, 'CELEBRATION_ANNIVERSARY', NULL, '🎉 {% with line = member_name|displayline %}{% if line %}**{{ line|mdsafe }}**{% endif %}{% endwith %} 데뷔 {{ years }}주년 축하합니다!{% if channel_id %}
https://youtube.com/channel/{{ channel_id }}{% endif %}', '2026-11-09 05:16:42.774308+00', '2026-11-09 05:16:42.774308+00', 2, 'richtext');
INSERT INTO public.notification_templates (id, template_key, channel_id, body, created_at, updated_at, row_version, format_variant) VALUES (48, 'CELEBRATION_BIRTHDAY', NULL, '🎂 {{ member_name|displayline|mdsafe }}{% if ordinal > 0 %} {{ ordinal }}번째{% endif %} 생일 축하합니다!{% if channel_id %}
https://youtube.com/channel/{{ channel_id }}{% endif %}', '2000-01-01 00:00:00+00', '2026-11-09 05:16:42.774308+00', 4, 'plain');
INSERT INTO public.notification_templates (id, template_key, channel_id, body, created_at, updated_at, row_version, format_variant) VALUES (172, 'CELEBRATION_BIRTHDAY', NULL, '🎂 {% with line = member_name|displayline %}{% if line %}**{{ line|mdsafe }}**{% endif %}{% endwith %}{% if ordinal > 0 %} {{ ordinal }}번째{% endif %} 생일 축하합니다!{% if channel_id %}
https://youtube.com/channel/{{ channel_id }}{% endif %}', '2026-11-09 05:16:42.774308+00', '2026-11-09 05:16:42.774308+00', 2, 'richtext');
INSERT INTO public.notification_templates (id, template_key, channel_id, body, created_at, updated_at, row_version, format_variant) VALUES (16, 'CMD_ALARM_ADDED', NULL, '{%- if added -%}
✅ {{ member_name|displayline|mdsafe }} 알람을 설정했습니다.
방송 시작 5분 전에 알립니다.
{%- else -%}
ℹ️ {{ member_name|displayline|mdsafe }} 알람이 이미 설정되어 있습니다.
{%- endif -%}', '2000-01-01 00:00:00+00', '2026-11-09 05:16:42.774308+00', 5, 'plain');
INSERT INTO public.notification_templates (id, template_key, channel_id, body, created_at, updated_at, row_version, format_variant) VALUES (193, 'CMD_ALARM_ADDED', NULL, '{%- if added -%}
✅ {% with line = member_name|displayline %}{% if line %}**{{ line|mdsafe }}**{% endif %}{% endwith %} 알람을 설정했습니다.
방송 시작 5분 전에 알립니다.
{%- else -%}
ℹ️ {% with line = member_name|displayline %}{% if line %}**{{ line|mdsafe }}**{% endif %}{% endwith %} 알람이 이미 설정되어 있습니다.
{%- endif -%}', '2026-11-09 05:16:42.774308+00', '2026-11-09 05:16:42.774308+00', 2, 'richtext');
INSERT INTO public.notification_templates (id, template_key, channel_id, body, created_at, updated_at, row_version, format_variant) VALUES (18, 'CMD_ALARM_CLEARED', NULL, '{%- if count == 0 -%}
🔔 설정된 알람이 없습니다.
{%- else -%}
✅ 알람 {{ count }}개를 모두 해제했습니다.
{%- endif -%}', '2000-01-01 00:00:00+00', '2026-11-09 05:16:42.774308+00', 4, 'plain');
INSERT INTO public.notification_templates (id, template_key, channel_id, body, created_at, updated_at, row_version, format_variant) VALUES (184, 'CMD_ALARM_CLEARED', NULL, '{%- if count == 0 -%}
🔔 설정된 알람이 없습니다.
{%- else -%}
✅ 알람 {{ count }}개를 모두 해제했습니다.
{%- endif -%}', '2026-11-09 05:16:42.774308+00', '2026-11-09 05:16:42.774308+00', 2, 'richtext');
INSERT INTO public.notification_templates (id, template_key, channel_id, body, created_at, updated_at, row_version, format_variant) VALUES (9, 'CMD_ALARM_LIST', NULL, '{%- if count == 0 -%}
🔔 설정된 알람이 없습니다.
예) {{ prefix|mdescape }}알람 추가 페코라
{%- else -%}
🔔 설정된 알람 · {{ count }}개
{%- for alarm in alarms %}
{% if loop.index0 == 0 %}
{% endif %}{{ loop.index }} · {{ alarm.member_name|displayline|mdsafe }}{% if alarm.types_label %} ({{ alarm.types_label|displayline|mdsafe }}){% endif %}
{%- endfor -%}
{%- endif -%}', '2000-01-01 00:00:00+00', '2026-11-09 05:16:42.774308+00', 6, 'plain');
INSERT INTO public.notification_templates (id, template_key, channel_id, body, created_at, updated_at, row_version, format_variant) VALUES (177, 'CMD_ALARM_LIST', NULL, '{%- if count == 0 -%}
🔔 설정된 알람이 없습니다.
예) {{ prefix|mdescape }}알람 추가 페코라
{%- else -%}
🔔 **설정된 알람** · {{ count }}개
{%- for alarm in alarms %}
{% if loop.index0 == 0 %}
{% endif %}· {{ alarm.member_name|displayline|mdsafe }}{% if alarm.types_label %} ({{ alarm.types_label|displayline|mdsafe }}){% endif %}
{%- endfor -%}
{%- endif -%}', '2026-11-09 05:16:42.774308+00', '2026-11-09 05:16:42.774308+00', 2, 'richtext');
INSERT INTO public.notification_templates (id, template_key, channel_id, body, created_at, updated_at, row_version, format_variant) VALUES (50, 'CMD_AMBIGUOUS_MEMBER', NULL, '같은 이름의 멤버가 여러 명 있습니다.
{% for item in candidates %}{{ item.index }} · {{ item.name|displayline|mdsafe }}
{% endfor %}
예) {{ "%s%s %s"|format(prefix, command_example, first_name|displayline)|mdescape }}', '2000-01-01 00:00:00+00', '2026-11-09 05:16:49.286172+00', 5, 'plain');
INSERT INTO public.notification_templates (id, template_key, channel_id, body, created_at, updated_at, row_version, format_variant) VALUES (179, 'CMD_AMBIGUOUS_MEMBER', NULL, '같은 이름의 멤버가 여러 명 있습니다.
{% for item in candidates %}· {{ item.name|displayline|mdsafe }}
{% endfor %}
예) {{ "%s%s %s"|format(prefix, command_example, first_name|displayline)|mdescape }}', '2026-11-09 05:16:42.774308+00', '2026-11-09 05:16:42.774308+00', 2, 'richtext');
INSERT INTO public.notification_templates (id, template_key, channel_id, body, created_at, updated_at, row_version, format_variant) VALUES (43, 'CMD_CALENDAR', NULL, '{%- if count == 0 -%}
📅 {{ year }}년 {{ month }}월 등록된 기념일이 없습니다.
{%- else -%}
📅 {{ year }}년 {{ month }}월 기념일 · {{ count }}개
{%- for day2 in days %}
{% if loop.index0 > 0 %}──────────{% endif %}
[{{ "%02d/%02d"|format(day2.month, day2.day) }}]
{%- for item in day2.entries %}
{% if item.is_birthday %}🎂 {{ item.name|displayline|mdsafe }} 생일{% else %}🎉 {{ item.name|displayline|mdsafe }} 데뷔 {{ item.years }}주년{% endif %}
{%- endfor %}
{%- endfor %}
{%- endif -%}', '2000-01-01 00:00:00+00', '2026-11-09 05:16:42.774308+00', 5, 'plain');
INSERT INTO public.notification_templates (id, template_key, channel_id, body, created_at, updated_at, row_version, format_variant) VALUES (169, 'CMD_CALENDAR', NULL, '{%- if count == 0 -%}
📅 {{ year }}년 {{ month }}월 등록된 기념일이 없습니다.
{%- else -%}
📅 **{{ year }}년 {{ month }}월 기념일** · {{ count }}개
{%- for day2 in days %}
{% if loop.index0 > 0 %}──────────{% endif %}
**{{ "%02d/%02d"|format(day2.month, day2.day) }}**
{%- for item in day2.entries %}
{% if item.is_birthday %}🎂 {{ item.name|displayline|mdsafe }} 생일{% else %}🎉 {{ item.name|displayline|mdsafe }} 데뷔 {{ item.years }}주년{% endif %}
{%- endfor %}
{%- endfor %}
{%- endif -%}', '2026-11-09 05:16:42.774308+00', '2026-11-09 05:16:42.774308+00', 2, 'richtext');
INSERT INTO public.notification_templates (id, template_key, channel_id, body, created_at, updated_at, row_version, format_variant) VALUES (15, 'CMD_CHANNEL_SCHEDULE', NULL, '{%- if not channel_name -%}
❌ 채널 정보를 찾을 수 없습니다.
{%- elif count == 0 -%}
📅 {{ channel_name|displayline|mdsafe }}: {{ days }}일 이내 예정된 방송이 없습니다.
{%- else -%}
📅 {{ channel_name|displayline|mdsafe }} 일정 · {{ count }}개 · {{ days }}일 이내
{%- for stream in streams %}{% if loop.index0 == 0 %}
{% if stream.is_live %}지금 방송 중{% else %}다음: {{ stream.time_info|mdsafe }}{% endif %}{% endif %}{% endfor %}
{%- if count > streams|length %}
전체 {{ count }}개 중 {{ streams|length }}개 표시
{%- endif %}
{%- for stream in streams %}
{% if loop.index0 > 0 %}──────────{% endif %}
{{ loop.index }} · {% if stream.is_live %}🔴 방송 중{% else %}{{ stream.time_info|mdsafe }}{% endif %}
{%- if stream.title|trim %}
{{ "\u200b" }}{{ stream.title|displayline|truncate(64)|mdsafe }}
{%- endif %}
{%- if stream.collab_members %}
콜라보: {{ stream.collab_members|displayline|mdsafe }}
{%- endif %}
{%- if stream.url %}
{{ stream.url }}
{%- endif %}
{%- endfor -%}
{%- endif -%}', '2000-01-01 00:00:00+00', '2026-11-09 05:16:49.286172+00', 7, 'plain');
INSERT INTO public.notification_templates (id, template_key, channel_id, body, created_at, updated_at, row_version, format_variant) VALUES (190, 'CMD_CHANNEL_SCHEDULE', NULL, '{%- if not channel_name|displayline -%}
❌ 채널 정보를 찾을 수 없습니다.
{%- elif count == 0 -%}
📅 {% with line = channel_name|displayline %}{% if line %}**{{ line|mdsafe }}**{% endif %}{% endwith %}: {{ days }}일 이내 예정된 방송이 없습니다.
{%- else -%}
📅 {% with line = channel_name|displayline %}{% if line %}**{{ line|mdsafe }}**{% endif %}{% endwith %} 일정 · {{ count }}개 · {{ days }}일 이내
{%- for stream in streams %}{% if loop.index0 == 0 %}
{% if stream.is_live %}지금 방송 중{% else %}다음: {{ stream.time_info|mdsafe }}{% endif %}{% endif %}{% endfor %}
{%- if count > streams|length %}
전체 {{ count }}개 중 {{ streams|length }}개 표시
{%- endif %}
{%- for stream in streams %}
{% if loop.index0 > 0 %}──────────{% endif %}
{% if stream.is_live %}🔴 **방송 중**{% else %}**{{ stream.time_info|mdsafe }}**{% endif %}
{%- with line = stream.title|displayline %}{% if line %}
{{ line|truncate(64)|mdsafe }}
{%- endif %}{% endwith %}
{%- if stream.collab_members %}
콜라보: {{ stream.collab_members|displayline|mdsafe }}
{%- endif %}
{%- if stream.url %}
{{ stream.url }}
{%- endif %}
{%- endfor -%}
{%- endif -%}', '2026-11-09 05:16:42.774308+00', '2026-11-09 05:16:49.286172+00', 5, 'richtext');
INSERT INTO public.notification_templates (id, template_key, channel_id, body, created_at, updated_at, row_version, format_variant) VALUES (13, 'CMD_HELP', NULL, '홀로라이브 봇 명령어

[방송]
{{ prefix|mdescape }}라이브 - 방송 중 목록
{{ prefix|mdescape }}라이브 [멤버명] - 멤버 라이브 확인
{{ prefix|mdescape }}예정 - 예정 방송 목록
{{ prefix|mdescape }}예정 [멤버명] - 멤버 예정 방송
{{ prefix|mdescape }}멤버 [이름] - 일주일 이내 방송 일정
{{ prefix|mdescape }}방송시간 [멤버명] [N일] - 방송 시간 합계(기본 7일)
{{ prefix|mdescape }}스케쥴 [멤버명] - 이번 주 일정 포스터

[방송 이력]
{{ prefix|mdescape }}방송이력/방송기록 [멤버명] [타입] - 종료된 방송 이력
{{ prefix|mdescape }}방송이력 경마 30 - 최근 30일 경마
{{ prefix|mdescape }}방송기록 페코라 게임 - 멤버·타입 필터
{{ prefix|mdescape }}방송이력 카테고리:게임 14일 개수:10 - 타입·기간·개수
타입: 게임/잡담/노래/ASMR/멤버십/이벤트/경마/동시시청/뉴스/기타/미분류
{{ prefix|mdescape }}방송이력 썸네일 [video_id] - 종료 방송 썸네일

[멤버]
{{ prefix|mdescape }}멤버 - 전체 멤버 목록
{{ prefix|mdescape }}정보 [멤버명] - 프로필 조회

[알람]
{{ prefix|mdescape }}알람 추가 [멤버명]
{{ prefix|mdescape }}알람 제거 [멤버명]
{{ prefix|mdescape }}알람 목록
{{ prefix|mdescape }}알람 초기화

[기념일]
{{ prefix|mdescape }}기념일 - 이번 달 생일·주년
{{ prefix|mdescape }}기념일 다음달 / 저번달

[기타]
{{ prefix|mdescape }}도움말 - 도움말', '2000-01-01 00:00:00+00', transaction_timestamp(), 10, 'plain');
INSERT INTO public.notification_templates (id, template_key, channel_id, body, created_at, updated_at, row_version, format_variant) VALUES (186, 'CMD_HELP', NULL, '**홀로라이브 봇 명령어**

**방송**
{{ prefix|mdescape }}라이브 - 방송 중 목록
{{ prefix|mdescape }}라이브 [멤버명] - 멤버 라이브 확인
{{ prefix|mdescape }}예정 - 예정 방송 목록
{{ prefix|mdescape }}예정 [멤버명] - 멤버 예정 방송
{{ prefix|mdescape }}멤버 [이름] - 일주일 이내 방송 일정
{{ prefix|mdescape }}방송시간 [멤버명] [N일] - 방송 시간 합계(기본 7일)
{{ prefix|mdescape }}스케쥴 [멤버명] - 이번 주 일정 포스터

**방송 이력**
{{ prefix|mdescape }}방송이력/방송기록 [멤버명] [타입] - 종료된 방송 이력
{{ prefix|mdescape }}방송이력 경마 30 - 최근 30일 경마
{{ prefix|mdescape }}방송기록 페코라 게임 - 멤버·타입 필터
{{ prefix|mdescape }}방송이력 카테고리:게임 14일 개수:10 - 타입·기간·개수
타입: 게임/잡담/노래/ASMR/멤버십/이벤트/경마/동시시청/뉴스/기타/미분류
{{ prefix|mdescape }}방송이력 썸네일 [video_id] - 종료 방송 썸네일

**멤버**
{{ prefix|mdescape }}멤버 - 전체 멤버 목록
{{ prefix|mdescape }}정보 [멤버명] - 프로필 조회

**알람**
{{ prefix|mdescape }}알람 추가 [멤버명]
{{ prefix|mdescape }}알람 제거 [멤버명]
{{ prefix|mdescape }}알람 목록
{{ prefix|mdescape }}알람 초기화

**기념일**
{{ prefix|mdescape }}기념일 - 이번 달 생일·주년
{{ prefix|mdescape }}기념일 다음달 / 저번달

**기타**
{{ prefix|mdescape }}도움말 - 도움말', '2026-11-09 05:16:42.774308+00', transaction_timestamp(), 7, 'richtext');
INSERT INTO public.notification_templates (id, template_key, channel_id, body, created_at, updated_at, row_version, format_variant) VALUES (11, 'CMD_LIVE_STREAMS', NULL, '{%- if count == 0 -%}
현재 방송 중인 멤버가 없습니다.
{%- else -%}
🔴 방송 중 · {{ count }}개
{%- set names = namespace(value=0) %}
{%- for item in streams %}{% with line = item.channel_name|displayline %}{% if line %}{% if names.value %} · {% else %}
{{ "\u200b" }}{% endif %}{{ line|mdsafe }}{% set names.value = names.value + 1 %}{% endif %}{% endwith %}{% endfor %}
{%- if count > streams|length %}
전체 {{ count }}개 중 {{ streams|length }}개 표시
{%- endif %}
{%- for stream in streams %}
{% if loop.index0 > 0 %}──────────{% endif %}
{{ loop.index }} · {{ stream.channel_name|displayline|mdsafe }}{%- if stream.elapsed %} · {{ stream.elapsed }}{%- endif %}
{%- if stream.title|trim %}
{{ "\u200b" }}{{ stream.title|displayline|truncate(64)|mdsafe }}
{%- endif %}
{%- if stream.collab_members %}
콜라보: {{ stream.collab_members|displayline|mdsafe }}
{%- endif %}
{%- if stream.url %}
{{ stream.url }}
{%- endif %}
{%- endfor -%}
{%- endif -%}', '2000-01-01 00:00:00+00', '2026-11-09 05:16:49.286172+00', 9, 'plain');
INSERT INTO public.notification_templates (id, template_key, channel_id, body, created_at, updated_at, row_version, format_variant) VALUES (196, 'CMD_LIVE_STREAMS', NULL, '{%- if count == 0 -%}
현재 방송 중인 멤버가 없습니다.
{%- else -%}
🔴 **방송 중** · {{ count }}개
{%- set names = namespace(value=0) %}
{%- for item in streams %}{% with line = item.channel_name|displayline %}{% if line %}{% if names.value %} · {% else %}
{% endif %}{{ line|mdsafe }}{% set names.value = names.value + 1 %}{% endif %}{% endwith %}{% endfor %}
{%- if count > streams|length %}
전체 {{ count }}개 중 {{ streams|length }}개 표시
{%- endif %}
{%- for stream in streams %}
{% if loop.index0 > 0 %}──────────{% endif %}
{% with line = stream.channel_name|displayline %}{% if line %}**{{ line|mdsafe }}**{% endif %}{% endwith %}{%- if stream.elapsed %} · {{ stream.elapsed }}{%- endif %}
{%- with line = stream.title|displayline %}{% if line %}
{{ line|truncate(64)|mdsafe }}
{%- endif %}{% endwith %}
{%- if stream.collab_members %}
콜라보: {{ stream.collab_members|displayline|mdsafe }}
{%- endif %}
{%- if stream.url %}
{{ stream.url }}
{%- endif %}
{%- endfor -%}
{%- endif -%}', '2026-11-09 05:16:42.774308+00', '2026-11-09 05:16:48.715959+00', 4, 'richtext');
INSERT INTO public.notification_templates (id, template_key, channel_id, body, created_at, updated_at, row_version, format_variant) VALUES (14, 'CMD_MEMBER_DIRECTORY', NULL, '{%- if groups|length == 0 -%}
👤 등록된 멤버가 없습니다.
{%- else -%}
👤 멤버 목록 · {{ total }}명
{%- for group in groups %}
{% if loop.index0 > 0 %}──────────{% endif %}
[{{ group.group_name|displayline|mdsafe }}]
{%- for item in group.members %}
{%- if item.primary or item.secondary %}
· {% if item.show_both %}{{ item.primary|displayline|mdsafe }} ({{ item.secondary|displayline|mdsafe }}){% elif item.primary %}{{ item.primary|displayline|mdsafe }}{% elif item.secondary %}{{ item.secondary|displayline|mdsafe }}{% endif %}
{%- endif %}
{%- endfor %}
{%- endfor %}
{%- endif -%}', '2000-01-01 00:00:00+00', '2026-11-09 05:16:42.774308+00', 5, 'plain');
INSERT INTO public.notification_templates (id, template_key, channel_id, body, created_at, updated_at, row_version, format_variant) VALUES (194, 'CMD_MEMBER_DIRECTORY', NULL, '{%- if groups|length == 0 -%}
👤 등록된 멤버가 없습니다.
{%- else -%}
👤 **멤버 목록** · {{ total }}명
{%- for group in groups %}
{% if loop.index0 > 0 %}──────────{% endif %}
{% with line = group.group_name|displayline %}{% if line %}**{{ line|mdsafe }}**{% endif %}{% endwith %}
{%- for item in group.members %}
{%- if item.primary|displayline or item.secondary|displayline %}
· {% if item.show_both and item.primary|displayline and item.secondary|displayline %}{{ item.primary|displayline|mdsafe }} ({{ item.secondary|displayline|mdsafe }}){% elif item.primary|displayline %}{{ item.primary|displayline|mdsafe }}{% elif item.secondary|displayline %}{{ item.secondary|displayline|mdsafe }}{% endif %}
{%- endif %}
{%- endfor %}
{%- endfor %}
{%- endif -%}', '2026-11-09 05:16:42.774308+00', '2026-11-09 05:16:42.774308+00', 2, 'richtext');
INSERT INTO public.notification_templates (id, template_key, channel_id, body, created_at, updated_at, row_version, format_variant) VALUES (45, 'CMD_MEMBER_NO_UPCOMING', NULL, '📅 {{ member_name|displayline|mdsafe }}: {{ hours }}시간 이내 예정된 방송이 없습니다.', '2000-01-01 00:00:00+00', '2026-11-09 05:16:49.286172+00', 5, 'plain');
INSERT INTO public.notification_templates (id, template_key, channel_id, body, created_at, updated_at, row_version, format_variant) VALUES (176, 'CMD_MEMBER_NO_UPCOMING', NULL, '📅 {% with line = member_name|displayline %}{% if line %}**{{ line|mdsafe }}**{% endif %}{% endwith %}: {{ hours }}시간 이내 예정된 방송이 없습니다.', '2026-11-09 05:16:42.774308+00', '2026-11-09 05:16:49.286172+00', 3, 'richtext');
INSERT INTO public.notification_templates (id, template_key, channel_id, body, created_at, updated_at, row_version, format_variant) VALUES (46, 'CMD_MEMBER_NOT_FOUND', NULL, '❌ ''{{ member_name|displayline|mdsafe }}'' 멤버를 찾을 수 없습니다.', '2000-01-01 00:00:00+00', '2026-11-09 05:16:42.774308+00', 4, 'plain');
INSERT INTO public.notification_templates (id, template_key, channel_id, body, created_at, updated_at, row_version, format_variant) VALUES (178, 'CMD_MEMBER_NOT_FOUND', NULL, '❌ ''{{ member_name|displayline|mdsafe }}'' 멤버를 찾을 수 없습니다.', '2026-11-09 05:16:42.774308+00', '2026-11-09 05:16:42.774308+00', 2, 'richtext');
INSERT INTO public.notification_templates (id, template_key, channel_id, body, created_at, updated_at, row_version, format_variant) VALUES (44, 'CMD_MEMBER_NOT_LIVE', NULL, '{{ "\u200b" }}{{ member_name|displayline|mdsafe }}: 현재 방송 중이 아닙니다.', '2000-01-01 00:00:00+00', '2026-11-09 05:16:42.774308+00', 4, 'plain');
INSERT INTO public.notification_templates (id, template_key, channel_id, body, created_at, updated_at, row_version, format_variant) VALUES (197, 'CMD_MEMBER_NOT_LIVE', NULL, '{% with line = member_name|displayline %}{% if line %}**{{ line|mdsafe }}**{% endif %}{% endwith %}: 현재 방송 중이 아닙니다.', '2026-11-09 05:16:42.774308+00', '2026-11-09 05:16:42.774308+00', 2, 'richtext');
INSERT INTO public.notification_templates (id, template_key, channel_id, body, created_at, updated_at, row_version, format_variant) VALUES (40, 'CMD_PROFILE', NULL, '{%- if names|length == 0 -%}
👤 멤버 정보
{%- else -%}
👤 {{ names[0]|displayline|mdsafe }}
{%- if names|length > 1 %}
별칭: {{ names[1:]|join(" / ")|displayline|mdsafe }}
{%- endif %}
{%- endif %}
{%- if catchphrase %}
"{{ catchphrase|displayline|mdsafe }}"
{%- endif %}
{%- if summary %}

{{ "\u200b" }}{{ summary|mdsafe|replace("\r\n", "\n")|replace("\n", "\n\u200b") }}
{%- endif %}
{%- if highlights %}

[하이라이트]
{%- for item in highlights %}
· {{ item|displayline|mdsafe }}
{%- endfor %}
{%- endif %}
{%- if data_rows %}

[프로필]
{%- for item in data_rows %}
{%- if item.multiline %}
{{ item.label|displayline|mdsafe }}:
{{ "\u200b" }}{{ item.value|mdsafe|replace("\r\n", "\n")|replace("\n", "\n\u200b") }}
{%- else %}
{{ item.label|displayline|mdsafe }}: {{ item.value|displayline|mdsafe }}
{%- endif %}
{%- endfor %}
{%- endif %}
{%- if social_links %}

[링크]
{%- for link in social_links %}
{% if loop.index0 > 0 %}
{% endif %}{{ link.label|displayline|mdsafe }}
{{ link.url }}
{%- endfor %}
{%- endif %}
{%- if official_url %}

공식 프로필
{{ official_url }}
{%- endif -%}', '2000-01-01 00:00:00+00', '2026-11-09 05:16:42.774308+00', 4, 'plain');
INSERT INTO public.notification_templates (id, template_key, channel_id, body, created_at, updated_at, row_version, format_variant) VALUES (174, 'CMD_PROFILE', NULL, '{%- if names|length == 0 -%}
👤 **멤버 정보**
{%- else -%}
👤 {% with line = names[0]|displayline %}{% if line %}**{{ line|mdsafe }}**{% else %}**멤버 정보**{% endif %}{% endwith %}
{%- if names|length > 1 %}
별칭: {{ names[1:]|join(" / ")|displayline|mdsafe }}
{%- endif %}
{%- endif %}
{%- with line = catchphrase|displayline %}{% if line %}
*"{{ line|mdsafe }}"*
{%- endif %}{% endwith %}
{%- if summary %}

{{ summary|mdsafe|replace("\r\n", "\n") }}
{%- endif %}
{%- if highlights %}

**하이라이트**
{%- for item in highlights %}
· {{ item|displayline|mdsafe }}
{%- endfor %}
{%- endif %}
{%- if data_rows %}

**프로필**
{%- for item in data_rows %}
{%- if item.multiline %}
{{ item.label|displayline|mdsafe }}:
{{ item.value|mdsafe|replace("\r\n", "\n") }}
{%- else %}
{{ item.label|displayline|mdsafe }}: {{ item.value|displayline|mdsafe }}
{%- endif %}
{%- endfor %}
{%- endif %}
{%- if social_links %}

**링크**
{%- for link in social_links %}
{% if loop.index0 > 0 %}
{% endif %}{{ link.label|displayline|mdsafe }}
{{ link.url }}
{%- endfor %}
{%- endif %}
{%- if official_url %}

**공식 프로필**
{{ official_url }}
{%- endif -%}', '2026-11-09 05:16:42.774308+00', '2026-11-09 05:16:42.774308+00', 2, 'richtext');
INSERT INTO public.notification_templates (id, template_key, channel_id, body, created_at, updated_at, row_version, format_variant) VALUES (12, 'CMD_UPCOMING_STREAMS', NULL, '{%- if count == 0 -%}
📅 {{ hours }}시간 이내 예정된 방송이 없습니다.
{%- else -%}
📅 예정 방송 · {{ count }}개 · {{ hours }}시간 이내
{%- for stream in streams %}{% if loop.index0 == 0 %}
다음: {% with line = stream.channel_name|displayline %}{% if line %}{{ line|mdsafe }} · {% endif %}{% endwith %}{{ stream.time_info|mdsafe }}{% endif %}{% endfor %}
{%- if count > streams|length %}
전체 {{ count }}개 중 {{ streams|length }}개 표시
{%- endif %}
{%- for stream in streams %}
{% if loop.index0 > 0 %}──────────{% endif %}
{{ loop.index }} · {% with line = stream.channel_name|displayline %}{% if line %}{{ line|mdsafe }} · {% endif %}{% endwith %}{{ stream.time_info|mdsafe }}
{%- if stream.title|trim %}
{{ "\u200b" }}{{ stream.title|displayline|truncate(64)|mdsafe }}
{%- endif %}
{%- if stream.collab_members %}
콜라보: {{ stream.collab_members|displayline|mdsafe }}
{%- endif %}
{%- if stream.url %}
{{ stream.url }}
{%- endif %}
{%- endfor -%}
{%- endif -%}', '2000-01-01 00:00:00+00', '2026-11-09 05:16:49.286172+00', 7, 'plain');
INSERT INTO public.notification_templates (id, template_key, channel_id, body, created_at, updated_at, row_version, format_variant) VALUES (198, 'CMD_UPCOMING_STREAMS', NULL, '{%- if count == 0 -%}
📅 {{ hours }}시간 이내 예정된 방송이 없습니다.
{%- else -%}
📅 **예정 방송** · {{ count }}개 · {{ hours }}시간 이내
{%- for stream in streams %}{% if loop.index0 == 0 %}
다음: {% with line = stream.channel_name|displayline %}{% if line %}{{ line|mdsafe }} · {% endif %}{% endwith %}{{ stream.time_info|mdsafe }}{% endif %}{% endfor %}
{%- if count > streams|length %}
전체 {{ count }}개 중 {{ streams|length }}개 표시
{%- endif %}
{%- for stream in streams %}
{% if loop.index0 > 0 %}──────────{% endif %}
{% with line = stream.channel_name|displayline %}{% if line %}**{{ line|mdsafe }}** · {% endif %}{% endwith %}{{ stream.time_info|mdsafe }}
{%- with line = stream.title|displayline %}{% if line %}
{{ line|truncate(64)|mdsafe }}
{%- endif %}{% endwith %}
{%- if stream.collab_members %}
콜라보: {{ stream.collab_members|displayline|mdsafe }}
{%- endif %}
{%- if stream.url %}
{{ stream.url }}
{%- endif %}
{%- endfor -%}
{%- endif -%}', '2026-11-09 05:16:42.774308+00', '2026-11-09 05:16:49.286172+00', 5, 'richtext');
INSERT INTO public.notification_templates (id, template_key, channel_id, body, created_at, updated_at, row_version, format_variant) VALUES (6, 'OUTBOX_COMMUNITY', NULL, '🔔 {{ member_name|displayline|mdsafe }} 커뮤니티 글
{%- if content_text|trim %}
{{ "\u200b" }}{{ content_text|displayline|truncate(100)|mdsafe }}
{%- endif %}
{%- if url %}
{{ url }}
{%- endif %}', '2000-01-01 00:00:00+00', '2026-11-09 05:16:42.774308+00', 4, 'plain');
INSERT INTO public.notification_templates (id, template_key, channel_id, body, created_at, updated_at, row_version, format_variant) VALUES (189, 'OUTBOX_COMMUNITY', NULL, '🔔 {% with line = member_name|displayline %}{% if line %}**{{ line|mdsafe }}**{% endif %}{% endwith %} 커뮤니티 글
{%- with line = content_text|displayline %}{% if line %}
{{ line|truncate(100)|mdsafe }}
{%- endif %}{% endwith %}
{%- if url %}
{{ url }}
{%- endif %}', '2026-11-09 05:16:42.774308+00', '2026-11-09 05:16:42.774308+00', 2, 'richtext');
INSERT INTO public.notification_templates (id, template_key, channel_id, body, created_at, updated_at, row_version, format_variant) VALUES (23, 'OUTBOX_COMMUNITY_GROUP', NULL, '🔔 {{ member_name|displayline|mdsafe }} 커뮤니티 글 · {{ count }}개
{%- set n = namespace(value=0) %}
{%- for item in items %}
{%- if item.content_text|trim or item.url %}
{% if n.value > 0 %}──────────{% endif %}
{% set n.value = n.value + 1 -%}
{{ n.value }} · {% if item.content_text|trim %}{{ item.content_text|displayline|truncate(100)|mdsafe }}{% else %}커뮤니티 글{% endif %}
{%- if item.url %}
{{ item.url }}
{%- endif %}
{%- endif %}
{%- endfor %}
{%- if n.value != count %}

전체 {{ count }}개 중 {{ n.value }}개 표시
{%- endif %}', '2000-01-01 00:00:00+00', '2026-11-09 05:16:42.774308+00', 5, 'plain');
INSERT INTO public.notification_templates (id, template_key, channel_id, body, created_at, updated_at, row_version, format_variant) VALUES (192, 'OUTBOX_COMMUNITY_GROUP', NULL, '🔔 {% with line = member_name|displayline %}{% if line %}**{{ line|mdsafe }}**{% endif %}{% endwith %} 커뮤니티 글 · {{ count }}개
{%- set n = namespace(value=0) %}
{%- for item in items %}
{%- if item.content_text|displayline or item.url %}
{% if n.value > 0 %}──────────{% endif %}
{% set n.value = n.value + 1 -%}
{% with line = item.content_text|displayline %}{% if line %}{{ line|truncate(100)|mdsafe }}{% else %}커뮤니티 글{% endif %}{% endwith %}
{%- if item.url %}
{{ item.url }}
{%- endif %}
{%- endif %}
{%- endfor %}
{%- if n.value != count %}

전체 {{ count }}개 중 {{ n.value }}개 표시
{%- endif %}', '2026-11-09 05:16:42.774308+00', '2026-11-09 05:16:42.774308+00', 2, 'richtext');
INSERT INTO public.notification_templates (id, template_key, channel_id, body, created_at, updated_at, row_version, format_variant) VALUES (5, 'OUTBOX_SHORTS', NULL, '🔔 {{ member_name|displayline|mdsafe }} 새 쇼츠
{%- if title|trim %}
{{ "\u200b" }}{{ title|displayline|truncate(64)|mdsafe }}
{%- endif %}
{%- if url %}
{{ url }}
{%- endif %}', '2000-01-01 00:00:00+00', '2026-11-09 05:16:42.774308+00', 4, 'plain');
INSERT INTO public.notification_templates (id, template_key, channel_id, body, created_at, updated_at, row_version, format_variant) VALUES (188, 'OUTBOX_SHORTS', NULL, '🔔 {% with line = member_name|displayline %}{% if line %}**{{ line|mdsafe }}**{% endif %}{% endwith %} 새 쇼츠
{%- with line = title|displayline %}{% if line %}
{{ line|truncate(64)|mdsafe }}
{%- endif %}{% endwith %}
{%- if url %}
{{ url }}
{%- endif %}', '2026-11-09 05:16:42.774308+00', '2026-11-09 05:16:42.774308+00', 2, 'richtext');
INSERT INTO public.notification_templates (id, template_key, channel_id, body, created_at, updated_at, row_version, format_variant) VALUES (22, 'OUTBOX_SHORTS_GROUP', NULL, '🔔 {{ member_name|displayline|mdsafe }} 새 쇼츠 · {{ count }}개
{%- set n = namespace(value=0) %}
{%- for item in items %}
{%- if item.title|trim or item.url %}
{% if n.value > 0 %}──────────{% endif %}
{% set n.value = n.value + 1 -%}
{{ n.value }} · {% if item.title|trim %}{{ item.title|displayline|truncate(64)|mdsafe }}{% else %}쇼츠{% endif %}
{%- if item.url %}
{{ item.url }}
{%- endif %}
{%- endif %}
{%- endfor %}
{%- if n.value != count %}

전체 {{ count }}개 중 {{ n.value }}개 표시
{%- endif %}', '2000-01-01 00:00:00+00', '2026-11-09 05:16:42.774308+00', 5, 'plain');
INSERT INTO public.notification_templates (id, template_key, channel_id, body, created_at, updated_at, row_version, format_variant) VALUES (199, 'OUTBOX_SHORTS_GROUP', NULL, '🔔 {% with line = member_name|displayline %}{% if line %}**{{ line|mdsafe }}**{% endif %}{% endwith %} 새 쇼츠 · {{ count }}개
{%- set n = namespace(value=0) %}
{%- for item in items %}
{%- if item.title|displayline or item.url %}
{% if n.value > 0 %}──────────{% endif %}
{% set n.value = n.value + 1 -%}
{% with line = item.title|displayline %}{% if line %}{{ line|truncate(64)|mdsafe }}{% else %}쇼츠{% endif %}{% endwith %}
{%- if item.url %}
{{ item.url }}
{%- endif %}
{%- endif %}
{%- endfor %}
{%- if n.value != count %}

전체 {{ count }}개 중 {{ n.value }}개 표시
{%- endif %}', '2026-11-09 05:16:42.774308+00', '2026-11-09 05:16:42.774308+00', 2, 'richtext');
INSERT INTO public.notification_templates (id, template_key, channel_id, body, created_at, updated_at, row_version, format_variant) VALUES (7, 'OUTBOX_VIDEO', NULL, '{% if kind == "LIVE_STREAM" %}🔴 {{ member_name|displayline|mdsafe }} 방송 시작{% elif is_upcoming_premiere %}🔔 {{ member_name|displayline|mdsafe }} {{ minutes_until_premiere }}분 후 공개 예정{% elif is_premiere %}🔔 {{ member_name|displayline|mdsafe }} 최초공개{% else %}🔔 {{ member_name|displayline|mdsafe }} 새 영상{% endif %}
{%- if title|trim %}
{{ "\u200b" }}{{ title|displayline|truncate(64)|mdsafe }}
{%- endif %}
{%- if url %}
{{ url }}
{%- endif %}', '2000-01-01 00:00:00+00', '2026-11-09 05:16:42.774308+00', 4, 'plain');
INSERT INTO public.notification_templates (id, template_key, channel_id, body, created_at, updated_at, row_version, format_variant) VALUES (191, 'OUTBOX_VIDEO', NULL, '{% if kind == "LIVE_STREAM" %}🔴 {% with line = member_name|displayline %}{% if line %}**{{ line|mdsafe }}**{% endif %}{% endwith %} 방송 시작{% elif is_upcoming_premiere %}🔔 {% with line = member_name|displayline %}{% if line %}**{{ line|mdsafe }}**{% endif %}{% endwith %} {{ minutes_until_premiere }}분 후 공개 예정{% elif is_premiere %}🔔 {% with line = member_name|displayline %}{% if line %}**{{ line|mdsafe }}**{% endif %}{% endwith %} 최초공개{% else %}🔔 {% with line = member_name|displayline %}{% if line %}**{{ line|mdsafe }}**{% endif %}{% endwith %} 새 영상{% endif %}
{%- with line = title|displayline %}{% if line %}
{{ line|truncate(64)|mdsafe }}
{%- endif %}{% endwith %}
{%- if url %}
{{ url }}
{%- endif %}', '2026-11-09 05:16:42.774308+00', '2026-11-09 05:16:42.774308+00', 2, 'richtext');
INSERT INTO public.notification_templates (id, template_key, channel_id, body, created_at, updated_at, row_version, format_variant) VALUES (21, 'OUTBOX_VIDEO_GROUP', NULL, '{% if kind == "LIVE_STREAM" %}🔴 {{ member_name|displayline|mdsafe }} 방송 시작{% elif kind == "NEW_VIDEO" %}🔔 {{ member_name|displayline|mdsafe }} 새 영상{% else %}🔔 {{ member_name|displayline|mdsafe }} 알림{% endif %} · {{ count }}개
{%- set n = namespace(value=0) %}
{%- for item in items %}
{%- if item.title|trim or item.url %}
{% if n.value > 0 %}──────────{% endif %}
{% set n.value = n.value + 1 -%}
{{ n.value }} · {% if item.title|trim %}{{ item.title|displayline|truncate(64)|mdsafe }}{% else %}영상{% endif %}
{%- if item.url %}
{{ item.url }}
{%- endif %}
{%- endif %}
{%- endfor %}
{%- if n.value != count %}

전체 {{ count }}개 중 {{ n.value }}개 표시
{%- endif %}', '2000-01-01 00:00:00+00', '2026-11-09 05:16:42.774308+00', 5, 'plain');
INSERT INTO public.notification_templates (id, template_key, channel_id, body, created_at, updated_at, row_version, format_variant) VALUES (195, 'OUTBOX_VIDEO_GROUP', NULL, '{% if kind == "LIVE_STREAM" %}🔴 {% with line = member_name|displayline %}{% if line %}**{{ line|mdsafe }}**{% endif %}{% endwith %} 방송 시작{% elif kind == "NEW_VIDEO" %}🔔 {% with line = member_name|displayline %}{% if line %}**{{ line|mdsafe }}**{% endif %}{% endwith %} 새 영상{% else %}🔔 {% with line = member_name|displayline %}{% if line %}**{{ line|mdsafe }}**{% endif %}{% endwith %} 알림{% endif %} · {{ count }}개
{%- set n = namespace(value=0) %}
{%- for item in items %}
{%- if item.title|displayline or item.url %}
{% if n.value > 0 %}──────────{% endif %}
{% set n.value = n.value + 1 -%}
{% with line = item.title|displayline %}{% if line %}{{ line|truncate(64)|mdsafe }}{% else %}영상{% endif %}{% endwith %}
{%- if item.url %}
{{ item.url }}
{%- endif %}
{%- endif %}
{%- endfor %}
{%- if n.value != count %}

전체 {{ count }}개 중 {{ n.value }}개 표시
{%- endif %}', '2026-11-09 05:16:42.774308+00', '2026-11-09 05:16:42.774308+00', 2, 'richtext');
INSERT INTO public.notification_templates (id, template_key, channel_id, body, created_at, updated_at, row_version, format_variant) VALUES (162, 'X_SPACE_STARTED', NULL, '🔴 {{ member_name|displayline|mdsafe }} 스페이스 시작
{%- if title|trim %}
{{ "\u200b" }}{{ title|displayline|truncate(64)|mdsafe }}
{%- endif %}
{%- if url %}
{{ url }}
{%- endif %}', '2026-11-09 05:14:22.911783+00', '2026-11-09 05:16:42.774308+00', 4, 'plain');
INSERT INTO public.notification_templates (id, template_key, channel_id, body, created_at, updated_at, row_version, format_variant) VALUES (170, 'X_SPACE_STARTED', NULL, '🔴 {% with line = member_name|displayline %}{% if line %}**{{ line|mdsafe }}**{% endif %}{% endwith %} 스페이스 시작
{%- with line = title|displayline %}{% if line %}
{{ line|truncate(64)|mdsafe }}
{%- endif %}{% endwith %}
{%- if url %}
{{ url }}
{%- endif %}', '2026-11-09 05:16:42.774308+00', '2026-11-09 05:16:42.774308+00', 2, 'richtext');

INSERT INTO public.observation_contract_generations (provider, observation_kind, current_schema_version, current_generation, updated_by, updated_at, provider_id, observation_kind_id) VALUES ('youtubejs', 'community_page', 1, 1, 'migration-144', '2026-11-09 05:14:14.930526+00', 2, 1);
INSERT INTO public.observation_contract_generations (provider, observation_kind, current_schema_version, current_generation, updated_by, updated_at, provider_id, observation_kind_id) VALUES ('youtubejs', 'shorts_list', 1, 1, 'migration-144', '2026-11-09 05:14:14.930526+00', 2, 3);
INSERT INTO public.observation_contract_generations (provider, observation_kind, current_schema_version, current_generation, updated_by, updated_at, provider_id, observation_kind_id) VALUES ('youtubejs', 'channel_profile', 1, 1, 'migration-144', '2026-11-09 05:14:14.930526+00', 2, 5);
INSERT INTO public.observation_contract_generations (provider, observation_kind, current_schema_version, current_generation, updated_by, updated_at, provider_id, observation_kind_id) VALUES ('youtubejs', 'channel_photo', 1, 1, 'migration-144', '2026-11-09 05:14:14.930526+00', 2, 6);
INSERT INTO public.observation_contract_generations (provider, observation_kind, current_schema_version, current_generation, updated_by, updated_at, provider_id, observation_kind_id) VALUES ('holodex', 'schedule_snapshot', 1, 1, 'migration-144', '2026-11-09 05:14:14.930526+00', 1, 7);
INSERT INTO public.observation_contract_generations (provider, observation_kind, current_schema_version, current_generation, updated_by, updated_at, provider_id, observation_kind_id) VALUES ('holodex', 'channel_profile', 1, 1, 'migration-144', '2026-11-09 05:14:14.930526+00', 1, 5);
INSERT INTO public.observation_contract_generations (provider, observation_kind, current_schema_version, current_generation, updated_by, updated_at, provider_id, observation_kind_id) VALUES ('holodex', 'channel_photo', 1, 1, 'migration-144', '2026-11-09 05:14:14.930526+00', 1, 6);
INSERT INTO public.observation_contract_generations (provider, observation_kind, current_schema_version, current_generation, updated_by, updated_at, provider_id, observation_kind_id) VALUES ('hololive_official', 'schedule_snapshot', 1, 1, 'migration-144', '2026-11-09 05:14:14.930526+00', 3, 7);
INSERT INTO public.observation_contract_generations (provider, observation_kind, current_schema_version, current_generation, updated_by, updated_at, provider_id, observation_kind_id) VALUES ('youtubejs', 'channel_live_check', 1, 1, 'migration-218', '2026-11-09 05:14:28.930076+00', 2, 8);
INSERT INTO public.observation_contract_generations (provider, observation_kind, current_schema_version, current_generation, updated_by, updated_at, provider_id, observation_kind_id) VALUES ('holodex', 'live_snapshot', 1, 2, 'migration-225', '2026-11-09 05:14:30.676594+00', 1, 4);
INSERT INTO public.observation_contract_generations (provider, observation_kind, current_schema_version, current_generation, updated_by, updated_at, provider_id, observation_kind_id) VALUES ('youtubejs', 'video_list', 1, 2, 'migration-260', '2026-11-09 05:15:26.336796+00', 2, 2);
INSERT INTO public.observation_contract_generations (provider, observation_kind, current_schema_version, current_generation, updated_by, updated_at, provider_id, observation_kind_id) VALUES ('youtubejs', 'live_snapshot', 1, 3, 'migration-008', transaction_timestamp(), 2, 4);
INSERT INTO public.observation_contract_generations (provider, observation_kind, current_schema_version, current_generation, updated_by, updated_at, provider_id, observation_kind_id) VALUES ('youtubejs', 'video_live_check', 2, 2, 'migration-008', transaction_timestamp(), 2, 9);

INSERT INTO public.schedule_poster_translation_memo (id, body, revision, updated_at) VALUES (true, '', 1, NULL);

INSERT INTO public.source_observation_completeness_values (id, name) VALUES (1, 'COMPLETE');
INSERT INTO public.source_observation_completeness_values (id, name) VALUES (2, 'PARTIAL');
INSERT INTO public.source_observation_completeness_values (id, name) VALUES (3, 'UNKNOWN');

INSERT INTO public.source_observation_continuity_values (id, name) VALUES (1, 'CONTIGUOUS');
INSERT INTO public.source_observation_continuity_values (id, name) VALUES (2, 'GAP_UNRESOLVED');
INSERT INTO public.source_observation_continuity_values (id, name) VALUES (3, 'NOT_APPLICABLE');

INSERT INTO public.source_observation_kinds (id, name) VALUES (1, 'community_page');
INSERT INTO public.source_observation_kinds (id, name) VALUES (2, 'video_list');
INSERT INTO public.source_observation_kinds (id, name) VALUES (3, 'shorts_list');
INSERT INTO public.source_observation_kinds (id, name) VALUES (4, 'live_snapshot');
INSERT INTO public.source_observation_kinds (id, name) VALUES (5, 'channel_profile');
INSERT INTO public.source_observation_kinds (id, name) VALUES (6, 'channel_photo');
INSERT INTO public.source_observation_kinds (id, name) VALUES (7, 'schedule_snapshot');
INSERT INTO public.source_observation_kinds (id, name) VALUES (8, 'channel_live_check');
INSERT INTO public.source_observation_kinds (id, name) VALUES (9, 'video_live_check');

INSERT INTO public.source_observation_payload_gc_state (singleton, cursor_id) VALUES (true, 0);

INSERT INTO public.source_observation_provenance_gc_state (singleton, cursor_id) VALUES (true, 0);

INSERT INTO public.source_observation_providers (id, name) VALUES (1, 'holodex');
INSERT INTO public.source_observation_providers (id, name) VALUES (2, 'youtubejs');
INSERT INTO public.source_observation_providers (id, name) VALUES (3, 'hololive_official');

INSERT INTO public.source_observation_repeat_retention_state (singleton, cursor_id) VALUES (true, 0);

INSERT INTO public.source_observation_retention_state (singleton, cursor_received_at, cursor_id, upper_received_at, upper_id) VALUES (true, '-infinity', 0, NULL, NULL);

SELECT pg_catalog.setval('public.acl_rooms_id_seq', 1, false);

SELECT pg_catalog.setval('public.acl_settings_id_seq', 1, false);

SELECT pg_catalog.setval('public.alarm_dispatch_admin_actions_id_seq', 1, false);

SELECT pg_catalog.setval('public.alarm_dispatch_deliveries_id_seq', 1, false);

SELECT pg_catalog.setval('public.alarm_dispatch_event_collisions_id_seq', 1, false);

SELECT pg_catalog.setval('public.alarm_dispatch_events_id_seq', 1, false);

SELECT pg_catalog.setval('public.alarm_dispatch_send_units_id_seq', 1, false);

SELECT pg_catalog.setval('public.alarms_id_seq', 1, false);

SELECT pg_catalog.setval('public.event_grade_requests_id_seq', 1, false);

SELECT pg_catalog.setval('public.members_id_seq', 27, true);

SELECT pg_catalog.setval('public.message_strings_id_seq', 172, true);

SELECT pg_catalog.setval('public.notification_template_revisions_id_seq', 1, false);

SELECT pg_catalog.setval('public.notification_templates_id_seq', 204, true);

SELECT pg_catalog.setval('public.schedule_poster_notices_id_seq', 1, false);

SELECT pg_catalog.setval('public.source_observation_collisions_id_seq', 1, false);

SELECT pg_catalog.setval('public.source_observation_decisions_id_seq', 1, false);

SELECT pg_catalog.setval('public.source_observation_entity_kinds_id_seq', 1, false);

SELECT pg_catalog.setval('public.source_observation_payloads_id_seq', 1, false);

SELECT pg_catalog.setval('public.source_observation_provenances_id_seq', 1, false);

SELECT pg_catalog.setval('public.source_observations_id_seq', 1, false);

SELECT pg_catalog.setval('public.source_reconciliation_conflicts_id_seq', 1, false);

SELECT pg_catalog.setval('public.youtube_collection_projection_generations_generation_seq', 1, false);

SELECT pg_catalog.setval('public.youtube_notification_delivery_id_seq', 1, false);

SELECT pg_catalog.setval('public.youtube_notification_delivery_telemetry_id_seq', 1, false);

SELECT pg_catalog.setval('public.youtube_notification_outbox_id_seq', 1, false);

ALTER TABLE ONLY public.acl_rooms
    ADD CONSTRAINT acl_rooms_pkey PRIMARY KEY (id);

ALTER TABLE ONLY public.acl_settings
    ADD CONSTRAINT acl_settings_key_key UNIQUE (key);

ALTER TABLE ONLY public.acl_settings
    ADD CONSTRAINT acl_settings_pkey PRIMARY KEY (id);

ALTER TABLE ONLY public.alarm_dispatch_admin_actions
    ADD CONSTRAINT alarm_dispatch_admin_actions_pkey PRIMARY KEY (id);

ALTER TABLE ONLY public.alarm_dispatch_closeout_receipts
    ADD CONSTRAINT alarm_dispatch_closeout_receipts_pkey PRIMARY KEY (receipt_id);

ALTER TABLE ONLY public.alarm_dispatch_closeout_receipts
    ADD CONSTRAINT alarm_dispatch_closeout_receipts_send_unit_id_key UNIQUE (send_unit_id);

ALTER TABLE ONLY public.alarm_dispatch_deliveries
    ADD CONSTRAINT alarm_dispatch_deliveries_dedupe_key_key UNIQUE (dedupe_key);

ALTER TABLE ONLY public.alarm_dispatch_deliveries
    ADD CONSTRAINT alarm_dispatch_deliveries_pkey PRIMARY KEY (id);

ALTER TABLE ONLY public.alarm_dispatch_event_collisions
    ADD CONSTRAINT alarm_dispatch_event_collisio_event_key_incoming_payload_ha_key UNIQUE (event_key, incoming_payload_hash);

ALTER TABLE ONLY public.alarm_dispatch_event_collisions
    ADD CONSTRAINT alarm_dispatch_event_collisions_pkey PRIMARY KEY (id);

ALTER TABLE ONLY public.alarm_dispatch_events
    ADD CONSTRAINT alarm_dispatch_events_event_key_key UNIQUE (event_key);

ALTER TABLE ONLY public.alarm_dispatch_events
    ADD CONSTRAINT alarm_dispatch_events_pkey PRIMARY KEY (id);

ALTER TABLE ONLY public.alarm_dispatch_send_units
    ADD CONSTRAINT alarm_dispatch_send_units_client_request_id_key UNIQUE (client_request_id);

ALTER TABLE ONLY public.alarm_dispatch_send_units
    ADD CONSTRAINT alarm_dispatch_send_units_pkey PRIMARY KEY (id);

ALTER TABLE ONLY public.alarm_dispatch_send_units
    ADD CONSTRAINT alarm_dispatch_send_units_unit_key_key UNIQUE (unit_key);

ALTER TABLE ONLY public.alarm_room_display_names
    ADD CONSTRAINT alarm_room_display_names_pkey PRIMARY KEY (room_id);

ALTER TABLE ONLY public.alarm_upcoming_candidates
    ADD CONSTRAINT alarm_upcoming_candidates_pkey PRIMARY KEY (dedupe_key);

ALTER TABLE ONLY public.alarms
    ADD CONSTRAINT alarms_pkey PRIMARY KEY (id);

ALTER TABLE ONLY public.event_grade_borders
    ADD CONSTRAINT event_grade_borders_pkey PRIMARY KEY (region, event_id, chapter_id, board_kind, is_final, rank);

ALTER TABLE ONLY public.event_grade_catalogs
    ADD CONSTRAINT event_grade_catalogs_pkey PRIMARY KEY (region);

ALTER TABLE ONLY public.event_grade_chapters
    ADD CONSTRAINT event_grade_chapters_pkey PRIMARY KEY (region, event_id, chapter_id);

ALTER TABLE ONLY public.event_grade_chapters
    ADD CONSTRAINT event_grade_chapters_region_chapter_id_key UNIQUE (region, chapter_id);

ALTER TABLE ONLY public.event_grade_collection_leases
    ADD CONSTRAINT event_grade_collection_leases_pkey PRIMARY KEY (job_key);

ALTER TABLE ONLY public.event_grade_consumer_offsets
    ADD CONSTRAINT event_grade_consumer_offsets_pkey PRIMARY KEY (region);

ALTER TABLE ONLY public.event_grade_observations
    ADD CONSTRAINT event_grade_observations_job_key_owner_instance_fence_epoch_key UNIQUE (job_key, owner_instance, fence_epoch);

ALTER TABLE ONLY public.event_grade_observations
    ADD CONSTRAINT event_grade_observations_pkey PRIMARY KEY (region, seq);

ALTER TABLE ONLY public.event_grade_regions
    ADD CONSTRAINT event_grade_regions_pkey PRIMARY KEY (region);

ALTER TABLE ONLY public.event_grade_requests
    ADD CONSTRAINT event_grade_requests_pkey PRIMARY KEY (id);

ALTER TABLE ONLY public.event_grade_requests
    ADD CONSTRAINT event_grade_requests_room_id_user_id_region_event_id_chapte_key UNIQUE (room_id, user_id, region, event_id, chapter_id, board_kind);

ALTER TABLE ONLY public.kakao_room_delivery_pauses
    ADD CONSTRAINT kakao_room_delivery_pauses_pkey PRIMARY KEY (room_id);

ALTER TABLE ONLY public.kakao_rooms
    ADD CONSTRAINT kakao_rooms_pkey PRIMARY KEY (room_id);

ALTER TABLE ONLY public.member_schedule_card_templates
    ADD CONSTRAINT member_schedule_card_templates_pkey PRIMARY KEY (member_id);

ALTER TABLE ONLY public.members
    ADD CONSTRAINT members_pkey PRIMARY KEY (id);

ALTER TABLE ONLY public.message_strings
    ADD CONSTRAINT message_strings_pkey PRIMARY KEY (id);

ALTER TABLE ONLY public.notification_template_revisions
    ADD CONSTRAINT notification_template_revisions_pkey PRIMARY KEY (id);

ALTER TABLE ONLY public.notification_templates
    ADD CONSTRAINT notification_templates_pkey PRIMARY KEY (id);

ALTER TABLE ONLY public.observation_contract_generations
    ADD CONSTRAINT observation_contract_generations_pkey PRIMARY KEY (provider, observation_kind);

ALTER TABLE ONLY public.source_observation_completeness_values
    ADD CONSTRAINT pk_source_observation_completeness_values PRIMARY KEY (id);

ALTER TABLE ONLY public.source_observation_continuity_values
    ADD CONSTRAINT pk_source_observation_continuity_values PRIMARY KEY (id);

ALTER TABLE ONLY public.source_observation_kinds
    ADD CONSTRAINT pk_source_observation_kinds PRIMARY KEY (id);

ALTER TABLE ONLY public.source_observation_providers
    ADD CONSTRAINT pk_source_observation_providers PRIMARY KEY (id);

ALTER TABLE ONLY public.schedule_poster_changes
    ADD CONSTRAINT schedule_poster_changes_pkey PRIMARY KEY (post_id, channel_id, item);

ALTER TABLE ONLY public.schedule_poster_notices
    ADD CONSTRAINT schedule_poster_notices_pkey PRIMARY KEY (id);

ALTER TABLE ONLY public.schedule_poster_posts
    ADD CONSTRAINT schedule_poster_posts_pkey PRIMARY KEY (post_id, channel_id);

ALTER TABLE ONLY public.schedule_poster_rows
    ADD CONSTRAINT schedule_poster_rows_pkey PRIMARY KEY (poster_id, ordinal);

ALTER TABLE ONLY public.schedule_poster_translation_memo
    ADD CONSTRAINT schedule_poster_translation_memo_pkey PRIMARY KEY (id);

ALTER TABLE ONLY public.schedule_posters
    ADD CONSTRAINT schedule_posters_pkey PRIMARY KEY (id);

ALTER TABLE ONLY public.source_collection_checkpoints
    ADD CONSTRAINT source_collection_checkpoints_pkey PRIMARY KEY (provider, observation_kind, subject_key, scope_sha256);

ALTER TABLE ONLY public.source_observation_applications
    ADD CONSTRAINT source_observation_applications_pkey PRIMARY KEY (observation_id, entity_kind_id, entity_key);

ALTER TABLE ONLY public.source_observation_collisions
    ADD CONSTRAINT source_observation_collisions_pkey PRIMARY KEY (id);

ALTER TABLE ONLY public.source_observation_consumer_offsets
    ADD CONSTRAINT source_observation_consumer_offsets_pkey PRIMARY KEY (consumer_name, observation_kind);

ALTER TABLE ONLY public.source_observation_decisions
    ADD CONSTRAINT source_observation_decisions_pkey PRIMARY KEY (id);

ALTER TABLE ONLY public.source_observation_entity_kinds
    ADD CONSTRAINT source_observation_entity_kinds_pkey PRIMARY KEY (id);

ALTER TABLE ONLY public.source_observation_payload_gc_state
    ADD CONSTRAINT source_observation_payload_gc_state_pkey PRIMARY KEY (singleton);

ALTER TABLE ONLY public.source_observation_payloads
    ADD CONSTRAINT source_observation_payloads_pkey PRIMARY KEY (id);

ALTER TABLE ONLY public.source_observation_provenance_gc_state
    ADD CONSTRAINT source_observation_provenance_gc_state_pkey PRIMARY KEY (singleton);

ALTER TABLE ONLY public.source_observation_provenances
    ADD CONSTRAINT source_observation_provenances_pkey PRIMARY KEY (id);

ALTER TABLE ONLY public.source_observation_queue
    ADD CONSTRAINT source_observation_queue_pkey PRIMARY KEY (observation_id);

ALTER TABLE ONLY public.source_observation_repeat_heads
    ADD CONSTRAINT source_observation_repeat_heads_observation_id_key UNIQUE (observation_id);

ALTER TABLE ONLY public.source_observation_repeat_heads
    ADD CONSTRAINT source_observation_repeat_heads_pkey PRIMARY KEY (provider_id, observation_kind_id, subject_key, scope_sha256);

ALTER TABLE ONLY public.source_observation_repeat_retention_state
    ADD CONSTRAINT source_observation_repeat_retention_state_pkey PRIMARY KEY (singleton);

ALTER TABLE ONLY public.source_observation_repeats
    ADD CONSTRAINT source_observation_repeats_pkey PRIMARY KEY (observation_id);

ALTER TABLE ONLY public.source_observation_replay_epoch
    ADD CONSTRAINT source_observation_replay_epoch_pkey PRIMARY KEY (singleton);

ALTER TABLE ONLY public.source_observation_retention_state
    ADD CONSTRAINT source_observation_retention_state_pkey PRIMARY KEY (singleton);

ALTER TABLE ONLY public.source_observation_subject_heads
    ADD CONSTRAINT source_observation_subject_heads_pkey PRIMARY KEY (provider, observation_kind, subject_key);

ALTER TABLE ONLY public.source_observations
    ADD CONSTRAINT source_observations_pkey PRIMARY KEY (id);

ALTER TABLE ONLY public.source_reconciliation_conflicts
    ADD CONSTRAINT source_reconciliation_conflicts_pkey PRIMARY KEY (id);

ALTER TABLE ONLY public.observation_contract_generations
    ADD CONSTRAINT uq_observation_contract_generation_ids UNIQUE (provider_id, observation_kind_id);

ALTER TABLE ONLY public.source_observation_completeness_values
    ADD CONSTRAINT uq_source_observation_completeness_values_id_name UNIQUE (id, name);

ALTER TABLE ONLY public.source_observation_completeness_values
    ADD CONSTRAINT uq_source_observation_completeness_values_name UNIQUE (name);

ALTER TABLE ONLY public.source_observation_continuity_values
    ADD CONSTRAINT uq_source_observation_continuity_values_id_name UNIQUE (id, name);

ALTER TABLE ONLY public.source_observation_continuity_values
    ADD CONSTRAINT uq_source_observation_continuity_values_name UNIQUE (name);

ALTER TABLE ONLY public.source_observation_decisions
    ADD CONSTRAINT uq_source_observation_decision UNIQUE (name);

ALTER TABLE ONLY public.source_observation_entity_kinds
    ADD CONSTRAINT uq_source_observation_entity_kind UNIQUE (name);

ALTER TABLE ONLY public.source_observations
    ADD CONSTRAINT uq_source_observation_identity UNIQUE (observation_key, schema_version, contract_generation);

ALTER TABLE ONLY public.source_observation_kinds
    ADD CONSTRAINT uq_source_observation_kinds_id_name UNIQUE (id, name);

ALTER TABLE ONLY public.source_observation_kinds
    ADD CONSTRAINT uq_source_observation_kinds_name UNIQUE (name);

ALTER TABLE ONLY public.source_observation_payloads
    ADD CONSTRAINT uq_source_observation_payload_digest UNIQUE (observation_kind, schema_version, canonical_profile, payload_sha256);

ALTER TABLE ONLY public.source_observation_provenances
    ADD CONSTRAINT uq_source_observation_provenance UNIQUE (job_key, collector_instance, collection_job_kind);

ALTER TABLE ONLY public.source_observation_providers
    ADD CONSTRAINT uq_source_observation_providers_id_name UNIQUE (id, name);

ALTER TABLE ONLY public.source_observation_providers
    ADD CONSTRAINT uq_source_observation_providers_name UNIQUE (name);

ALTER TABLE ONLY public.source_reconciliation_conflicts
    ADD CONSTRAINT uq_source_reconciliation_conflict UNIQUE (observation_id, entity_kind, entity_key, field_name);

ALTER TABLE ONLY public.youtube_channel_live_checks
    ADD CONSTRAINT uq_youtube_channel_live_checks_observation UNIQUE (observation_id);

ALTER TABLE ONLY public.youtube_live_pending_ends
    ADD CONSTRAINT uq_youtube_live_pending_end_observation UNIQUE (video_id, observation_id);

ALTER TABLE ONLY public.youtube_live_review_receipt_facts
    ADD CONSTRAINT uq_youtube_live_review_receipt_facts_video UNIQUE (video_id, receipt_id);

ALTER TABLE ONLY public.youtube_live_time_finalizations
    ADD CONSTRAINT uq_youtube_live_time_finalizations_observation UNIQUE (observation_id);

ALTER TABLE ONLY public.youtube_video_availability
    ADD CONSTRAINT uq_youtube_video_availability_observation UNIQUE (observation_id);

ALTER TABLE ONLY public.message_strings
    ADD CONSTRAINT ux_message_strings UNIQUE (namespace, key);

ALTER TABLE ONLY public.x_space_session
    ADD CONSTRAINT x_space_session_pkey PRIMARY KEY (id);

ALTER TABLE ONLY public.x_space_starts
    ADD CONSTRAINT x_space_starts_pkey PRIMARY KEY (space_id);

ALTER TABLE ONLY public.youtube_broadcast_type_decisions
    ADD CONSTRAINT youtube_broadcast_type_decisions_pkey PRIMARY KEY (video_id);

ALTER TABLE ONLY public.youtube_channel_live_checks
    ADD CONSTRAINT youtube_channel_live_checks_pkey PRIMARY KEY (channel_id);

ALTER TABLE ONLY public.youtube_channel_photo_heads
    ADD CONSTRAINT youtube_channel_photo_heads_pkey PRIMARY KEY (channel_id, kind);

ALTER TABLE ONLY public.youtube_channel_photo_variants
    ADD CONSTRAINT youtube_channel_photo_variants_pkey PRIMARY KEY (channel_id, kind, provider, scheduled_for);

ALTER TABLE ONLY public.youtube_channel_profile_evidence
    ADD CONSTRAINT youtube_channel_profile_evidence_pkey PRIMARY KEY (channel_id, scheduled_for, provider);

ALTER TABLE ONLY public.youtube_channel_profile_heads
    ADD CONSTRAINT youtube_channel_profile_heads_pkey PRIMARY KEY (channel_id);

ALTER TABLE ONLY public.youtube_channel_profiles
    ADD CONSTRAINT youtube_channel_profiles_pkey PRIMARY KEY (channel_id);

ALTER TABLE ONLY public.youtube_collection_job_leases
    ADD CONSTRAINT youtube_collection_job_leases_pkey PRIMARY KEY (job_key);

ALTER TABLE ONLY public.youtube_collection_projection_generations
    ADD CONSTRAINT youtube_collection_projection_generations_pkey PRIMARY KEY (generation);

ALTER TABLE ONLY public.youtube_collection_target_reasons
    ADD CONSTRAINT youtube_collection_target_reasons_pkey PRIMARY KEY (projection_generation, subject_key, observation_kind, reason_kind, reason_key);

ALTER TABLE ONLY public.youtube_collection_targets
    ADD CONSTRAINT youtube_collection_targets_pkey PRIMARY KEY (projection_generation, subject_key, observation_kind);

ALTER TABLE ONLY public.youtube_community_posts
    ADD CONSTRAINT youtube_community_posts_pkey PRIMARY KEY (post_id);

ALTER TABLE ONLY public.youtube_community_shorts_alarm_states
    ADD CONSTRAINT youtube_community_shorts_alarm_states_pkey PRIMARY KEY (kind, post_id);

ALTER TABLE ONLY public.youtube_community_shorts_source_posts
    ADD CONSTRAINT youtube_community_shorts_source_posts_pkey PRIMARY KEY (kind, post_id);

ALTER TABLE ONLY public.youtube_content_absence_slots
    ADD CONSTRAINT youtube_content_absence_slots_pkey PRIMARY KEY (channel_id, observation_kind, scheduled_for);

ALTER TABLE ONLY public.youtube_content_alarm_tracking
    ADD CONSTRAINT youtube_content_alarm_tracking_pkey PRIMARY KEY (kind, canonical_content_id);

ALTER TABLE ONLY public.youtube_content_channel_heads
    ADD CONSTRAINT youtube_content_channel_heads_pkey PRIMARY KEY (channel_id, observation_kind);

ALTER TABLE ONLY public.youtube_content_evidence_clocks
    ADD CONSTRAINT youtube_content_evidence_clocks_pkey PRIMARY KEY (video_id);

ALTER TABLE ONLY public.youtube_content_watermarks
    ADD CONSTRAINT youtube_content_watermarks_pkey PRIMARY KEY (channel_id, watermark_type);

ALTER TABLE ONLY public.youtube_live_absence_slots
    ADD CONSTRAINT youtube_live_absence_slots_pkey PRIMARY KEY (observation_id);

ALTER TABLE ONLY public.youtube_live_pending_ends
    ADD CONSTRAINT youtube_live_pending_ends_pkey PRIMARY KEY (video_id);

ALTER TABLE ONLY public.youtube_live_reconciliation_heads
    ADD CONSTRAINT youtube_live_reconciliation_heads_pkey PRIMARY KEY (video_id);

ALTER TABLE ONLY public.youtube_live_review_receipt_facts
    ADD CONSTRAINT youtube_live_review_receipt_facts_pkey PRIMARY KEY (receipt_id);

ALTER TABLE ONLY public.youtube_live_review_receipts
    ADD CONSTRAINT youtube_live_review_receipts_pkey PRIMARY KEY (receipt_id);

ALTER TABLE ONLY public.youtube_live_review_receipts
    ADD CONSTRAINT youtube_live_review_receipts_video_id_snapshot_sha256_key UNIQUE (video_id, snapshot_sha256);

ALTER TABLE ONLY public.youtube_live_runtime_state
    ADD CONSTRAINT youtube_live_runtime_state_pkey PRIMARY KEY (video_id);

ALTER TABLE ONLY public.youtube_live_session_application_heads
    ADD CONSTRAINT youtube_live_session_application_heads_pkey PRIMARY KEY (video_id);

ALTER TABLE ONLY public.youtube_live_sessions
    ADD CONSTRAINT youtube_live_sessions_pkey PRIMARY KEY (video_id);

ALTER TABLE ONLY public.youtube_live_time_finalizations
    ADD CONSTRAINT youtube_live_time_finalizations_pkey PRIMARY KEY (video_id);

ALTER TABLE ONLY public.youtube_notification_delivery_ledger
    ADD CONSTRAINT youtube_notification_delivery_ledger_pkey PRIMARY KEY (kind, logical_id, room_id);

ALTER TABLE ONLY public.youtube_notification_delivery
    ADD CONSTRAINT youtube_notification_delivery_pkey PRIMARY KEY (id);

ALTER TABLE ONLY public.youtube_notification_delivery_telemetry
    ADD CONSTRAINT youtube_notification_delivery_telemetry_pkey PRIMARY KEY (id);

ALTER TABLE ONLY public.youtube_notification_outbox
    ADD CONSTRAINT youtube_notification_outbox_pkey PRIMARY KEY (id);

ALTER TABLE ONLY public.youtube_notification_send_request
    ADD CONSTRAINT youtube_notification_send_request_pkey PRIMARY KEY (base_id);

ALTER TABLE ONLY public.youtube_schedule_items
    ADD CONSTRAINT youtube_schedule_items_pkey PRIMARY KEY (group_key, provider, external_id);

ALTER TABLE ONLY public.youtube_video_availability
    ADD CONSTRAINT youtube_video_availability_pkey PRIMARY KEY (video_id);

ALTER TABLE ONLY public.youtube_videos
    ADD CONSTRAINT youtube_videos_pkey PRIMARY KEY (video_id);

CREATE INDEX event_grade_chapters_due ON public.event_grade_chapters USING btree (region, GREATEST(event_ends_at, reveals_at));

CREATE INDEX event_grade_requests_due ON public.event_grade_requests USING btree (region, event_id, chapter_id, id) WHERE (outcome IS NULL);

CREATE INDEX event_grade_requests_pending ON public.event_grade_requests USING btree (id) WHERE ((outcome IS NOT NULL) AND (published_at IS NULL) AND (dispatch_rejection IS NULL));

CREATE INDEX idx_alarm_dispatch_admin_actions_delivery ON public.alarm_dispatch_admin_actions USING btree (delivery_id);

CREATE INDEX idx_alarm_dispatch_deliveries_cancelled_retention ON public.alarm_dispatch_deliveries USING btree (cancelled_at, id) WHERE (status = 'cancelled'::text);

CREATE INDEX idx_alarm_dispatch_deliveries_dlq_retention ON public.alarm_dispatch_deliveries USING btree (dlq_at, id) WHERE (status = 'dlq'::text);

CREATE INDEX idx_alarm_dispatch_deliveries_due ON public.alarm_dispatch_deliveries USING btree (next_attempt_at, id) WHERE (status = ANY (ARRAY['pending'::text, 'retry'::text]));

CREATE INDEX idx_alarm_dispatch_deliveries_event_id ON public.alarm_dispatch_deliveries USING btree (event_id);

CREATE INDEX idx_alarm_dispatch_deliveries_leased_expired ON public.alarm_dispatch_deliveries USING btree (lock_expires_at, id) WHERE (status = 'leased'::text);

CREATE INDEX idx_alarm_dispatch_deliveries_quarantined_retention ON public.alarm_dispatch_deliveries USING btree (quarantined_at, id) WHERE (status = 'quarantined'::text);

CREATE INDEX idx_alarm_dispatch_deliveries_send_unit ON public.alarm_dispatch_deliveries USING btree (send_unit_id) WHERE (send_unit_id IS NOT NULL);

CREATE INDEX idx_alarm_dispatch_deliveries_send_unit_due ON public.alarm_dispatch_deliveries USING btree (send_unit_id, next_attempt_at, id) WHERE ((send_unit_id IS NOT NULL) AND (status = ANY (ARRAY['pending'::text, 'retry'::text])));

CREATE INDEX idx_alarm_dispatch_deliveries_sending_stale ON public.alarm_dispatch_deliveries USING btree (sending_started_at, id) WHERE (status = 'sending'::text);

CREATE INDEX idx_alarm_dispatch_deliveries_sent_event_room ON public.alarm_dispatch_deliveries USING btree (event_id, room_id, sent_at DESC) WHERE ((status = 'sent'::text) AND (sent_at IS NOT NULL));

CREATE INDEX idx_alarm_dispatch_deliveries_sent_retention ON public.alarm_dispatch_deliveries USING btree (sent_at, id) WHERE (status = 'sent'::text);

CREATE INDEX idx_alarm_dispatch_deliveries_status_created ON public.alarm_dispatch_deliveries USING btree (status, created_at DESC);

CREATE INDEX idx_alarm_dispatch_event_collisions_existing_event ON public.alarm_dispatch_event_collisions USING btree (existing_event_id) WHERE (existing_event_id IS NOT NULL);

CREATE INDEX idx_alarm_dispatch_events_created ON public.alarm_dispatch_events USING btree (created_at, id);

CREATE INDEX idx_alarm_dispatch_events_live_stream_created ON public.alarm_dispatch_events USING btree (stream_id, created_at DESC) WHERE (alarm_type = 'LIVE'::public.alarm_type);

CREATE INDEX idx_alarm_dispatch_send_units_handoff_due ON public.alarm_dispatch_send_units USING btree (handoff_next_check_at, id) WHERE (handoff_next_check_at IS NOT NULL);

CREATE INDEX idx_alarm_upcoming_candidates_pending ON public.alarm_upcoming_candidates USING btree (checked_at, dedupe_key) WHERE (outcome = 'pending'::text);

CREATE INDEX idx_alarm_upcoming_candidates_terminal ON public.alarm_upcoming_candidates USING btree (terminal_at) WHERE (terminal_at IS NOT NULL);

CREATE INDEX idx_alarms_alarm_types_gin ON public.alarms USING gin (alarm_types);

CREATE INDEX idx_alarms_channel_created ON public.alarms USING btree (channel_id, created_at);

CREATE UNIQUE INDEX idx_alarms_room_channel_host ON public.alarms USING btree (room_id, channel_id, host_id);

CREATE INDEX idx_alarms_room_created ON public.alarms USING btree (room_id, created_at);

CREATE INDEX idx_members_active_channel ON public.members USING btree (channel_id) WHERE ((is_graduated = false) AND (channel_id IS NOT NULL));

CREATE INDEX idx_members_aliases_ja_gin ON public.members USING gin (((aliases -> 'ja'::text)));

CREATE INDEX idx_members_aliases_ko_gin ON public.members USING gin (((aliases -> 'ko'::text)));

CREATE INDEX idx_members_birthday_month_day ON public.members USING btree (EXTRACT(month FROM birthday), EXTRACT(day FROM birthday)) WHERE (birthday IS NOT NULL);

CREATE INDEX idx_members_channel_id ON public.members USING btree (channel_id) WHERE (channel_id IS NOT NULL);

CREATE INDEX idx_members_debut_date_month_day ON public.members USING btree (EXTRACT(month FROM debut_date), EXTRACT(day FROM debut_date)) WHERE (debut_date IS NOT NULL);

CREATE INDEX idx_members_english_name ON public.members USING btree (english_name);

CREATE INDEX idx_members_org_english_name ON public.members USING btree (org, english_name);

CREATE INDEX idx_members_photo_updated_at ON public.members USING btree (photo_updated_at);

CREATE UNIQUE INDEX idx_members_slug ON public.members USING btree (slug);

CREATE UNIQUE INDEX idx_room_list ON public.acl_rooms USING btree (room_id, list_type);

CREATE INDEX idx_source_observation_collisions_existing_observation ON public.source_observation_collisions USING btree (existing_observation_id);

CREATE INDEX idx_source_observation_collisions_occurred ON public.source_observation_collisions USING btree (occurred_at, id);

CREATE INDEX idx_source_observation_queue_claim ON public.source_observation_queue USING btree (available_at, observation_id) WHERE (status = 'PENDING'::text);

CREATE INDEX idx_source_observation_queue_dead_letter_retention ON public.source_observation_queue USING btree (dead_lettered_at, observation_id) WHERE (status = 'DEAD_LETTER'::text);

CREATE INDEX idx_source_observation_queue_lease_recovery ON public.source_observation_queue USING btree (lease_expires_at, observation_id) WHERE (status = 'PROCESSING'::text);

CREATE INDEX idx_source_observation_queue_processed_retention ON public.source_observation_queue USING btree (processed_at, observation_id) WHERE (status = 'PROCESSED'::text);

CREATE INDEX idx_source_observations_kind_id_received_id ON public.source_observations USING btree (observation_kind_id, received_at, id);

CREATE INDEX idx_source_observations_payload_id ON public.source_observations USING btree (payload_id);

CREATE INDEX idx_source_observations_provenance_id ON public.source_observations USING btree (provenance_id);

CREATE INDEX idx_template_revisions_template_created ON public.notification_template_revisions USING btree (template_id, created_at DESC);

CREATE INDEX idx_x_space_starts_first_seen ON public.x_space_starts USING btree (first_seen_at);

CREATE INDEX idx_ycat_kind_content ON public.youtube_content_alarm_tracking USING btree (kind, content_id);

CREATE INDEX idx_ycp_channel_first_seen ON public.youtube_community_posts USING btree (channel_id, first_seen_at DESC);

CREATE UNIQUE INDEX idx_ycsas_kind_content ON public.youtube_community_shorts_alarm_states USING btree (kind, content_id);

CREATE UNIQUE INDEX idx_ydt_delivery_attempt ON public.youtube_notification_delivery_telemetry USING btree (delivery_id, attempt_ordinal);

CREATE INDEX idx_ydt_logged_event_retention ON public.youtube_notification_delivery_telemetry USING btree (event_at, id) WHERE (logged_at IS NOT NULL);

CREATE INDEX idx_ydt_outbox ON public.youtube_notification_delivery_telemetry USING btree (outbox_id);

CREATE INDEX idx_ydt_pending_next ON public.youtube_notification_delivery_telemetry USING btree (next_attempt_at, event_at) WHERE (logged_at IS NULL);

CREATE INDEX idx_yls_channel ON public.youtube_live_sessions USING btree (channel_id);

CREATE INDEX idx_yls_ended_channel_history_sort ON public.youtube_live_sessions USING btree (channel_id, history_sort_at DESC, video_id DESC) WHERE (status = 'ENDED'::text);

CREATE INDEX idx_yls_ended_history_sort ON public.youtube_live_sessions USING btree (history_sort_at DESC, video_id DESC) WHERE (status = 'ENDED'::text);

CREATE INDEX idx_yls_live_first_seen ON public.youtube_live_sessions USING btree (live_first_seen_at, channel_id) WHERE (status = 'LIVE'::text);

CREATE INDEX idx_yls_status ON public.youtube_live_sessions USING btree (status);

CREATE UNIQUE INDEX idx_ynd_outbox_room ON public.youtube_notification_delivery USING btree (outbox_id, room_id);

CREATE INDEX idx_ynd_pending_due_created_id ON public.youtube_notification_delivery USING btree (next_attempt_at, created_at, id) WHERE (status = 'PENDING'::text);

CREATE INDEX idx_ynd_sending_stale ON public.youtube_notification_delivery USING btree (locked_at, id) WHERE (status = 'SENDING'::text);

CREATE UNIQUE INDEX idx_yno_kind_content ON public.youtube_notification_outbox USING btree (kind, content_id);

CREATE INDEX idx_yno_pending_due_created_id ON public.youtube_notification_outbox USING btree (next_attempt_at, created_at, id) WHERE (status = 'PENDING'::text);

CREATE INDEX idx_yno_status_created ON public.youtube_notification_outbox USING btree (status, created_at);

CREATE INDEX idx_youtube_channel_photo_variants_observation_id ON public.youtube_channel_photo_variants USING btree (observation_id);

CREATE INDEX idx_youtube_channel_photo_variants_received_at ON public.youtube_channel_photo_variants USING btree (received_at);

CREATE INDEX idx_youtube_channel_profile_evidence_observation_id ON public.youtube_channel_profile_evidence USING btree (observation_id);

CREATE INDEX idx_youtube_channel_profile_evidence_received_at ON public.youtube_channel_profile_evidence USING btree (received_at);

CREATE INDEX idx_youtube_collection_job_projection_generation ON public.youtube_collection_job_leases USING btree (projection_generation, job_key);

CREATE INDEX idx_youtube_collection_projection_retired_retention ON public.youtube_collection_projection_generations USING btree (valid_until, generation) WHERE (status = 'RETIRED'::text);

CREATE INDEX idx_youtube_collection_targets_generation_kind ON public.youtube_collection_targets USING btree (projection_generation, observation_kind, subject_key);

CREATE INDEX idx_youtube_content_absence_slots_effective ON public.youtube_content_absence_slots USING btree (channel_id, observation_kind, effective_at);

CREATE INDEX idx_youtube_content_absence_slots_observation_id ON public.youtube_content_absence_slots USING btree (observation_id);

CREATE INDEX idx_youtube_content_absence_slots_scheduled_for ON public.youtube_content_absence_slots USING btree (scheduled_for);

CREATE INDEX idx_youtube_content_evidence_clocks_last_absence_observation_id ON public.youtube_content_evidence_clocks USING btree (last_absence_observation_id);

CREATE INDEX idx_youtube_delivery_send_request ON public.youtube_notification_delivery USING btree (send_request_id) WHERE (send_request_id IS NOT NULL);

CREATE INDEX idx_youtube_live_absence_slots_channels ON public.youtube_live_absence_slots USING gin (((coverage -> 'requested_channel_ids'::text)));

CREATE INDEX idx_youtube_live_absence_slots_scheduled_for ON public.youtube_live_absence_slots USING btree (scheduled_for);

CREATE INDEX idx_youtube_live_pending_end_observation ON public.youtube_live_pending_ends USING btree (observation_id);

CREATE INDEX idx_youtube_live_reconciliation_due ON public.youtube_live_reconciliation_heads USING btree (next_end_check_at, video_id) WHERE (next_end_check_at IS NOT NULL);

CREATE INDEX idx_youtube_live_reconciliation_end_candidate ON public.youtube_live_reconciliation_heads USING btree (end_candidate_observation_id) WHERE (end_candidate_observation_id IS NOT NULL);

CREATE INDEX idx_youtube_live_reconciliation_heads_active_video ON public.youtube_live_reconciliation_heads USING btree (video_id) WHERE (status = ANY (ARRAY['LIVE'::text, 'UPCOMING'::text]));

CREATE INDEX idx_youtube_live_session_application_heads_observation ON public.youtube_live_session_application_heads USING btree (observation_id);

CREATE INDEX idx_youtube_send_request_handoff_due ON public.youtube_notification_send_request USING btree (handoff_next_check_at, base_id) WHERE (handoff_next_check_at IS NOT NULL);

CREATE INDEX idx_yv_channel_is_short ON public.youtube_videos USING btree (channel_id, is_short);

CREATE UNIQUE INDEX schedule_poster_notices_changed_key ON public.schedule_poster_notices USING btree (channel_id, post_id) WHERE ((kind = 'changed'::text) AND (status <> 'skipped'::text));

CREATE INDEX schedule_poster_notices_pending ON public.schedule_poster_notices USING btree (id) WHERE (status = 'pending'::text);

CREATE UNIQUE INDEX schedule_poster_notices_published_key ON public.schedule_poster_notices USING btree (poster_id) WHERE ((kind = 'published'::text) AND (status <> 'skipped'::text));

CREATE UNIQUE INDEX uq_youtube_collection_projection_one_current ON public.youtube_collection_projection_generations USING btree (status) WHERE (status = 'CURRENT'::text);

CREATE UNIQUE INDEX ux_notification_templates_channel_format ON public.notification_templates USING btree (template_key, channel_id, format_variant) WHERE (channel_id IS NOT NULL);

CREATE UNIQUE INDEX ux_notification_templates_default_format ON public.notification_templates USING btree (template_key, format_variant) WHERE (channel_id IS NULL);

CREATE TRIGGER alarm_dispatch_closeout_receipts_immutable BEFORE DELETE OR UPDATE ON public.alarm_dispatch_closeout_receipts FOR EACH ROW EXECUTE FUNCTION public.reject_alarm_dispatch_closeout_receipt_change();

CREATE TRIGGER alarm_dispatch_closeout_receipts_no_truncate BEFORE TRUNCATE ON public.alarm_dispatch_closeout_receipts FOR EACH STATEMENT EXECUTE FUNCTION public.reject_alarm_dispatch_closeout_receipt_change();

CREATE TRIGGER enforce_source_observation_collector_fence BEFORE INSERT ON public.source_observations FOR EACH ROW EXECUTE FUNCTION public.enforce_source_observation_collector_fence();

CREATE TRIGGER enforce_source_observation_collision_collector_identity BEFORE INSERT ON public.source_observation_collisions FOR EACH ROW EXECUTE FUNCTION public.enforce_source_observation_collision_collector_identity();

CREATE TRIGGER enforce_source_observation_provenance_collector_identity BEFORE INSERT ON public.source_observation_provenances FOR EACH ROW EXECUTE FUNCTION public.enforce_source_observation_provenance_collector_identity();

CREATE TRIGGER enforce_source_observation_queue_collector_fence BEFORE INSERT ON public.source_observation_queue FOR EACH ROW EXECUTE FUNCTION public.enforce_source_observation_queue_collector_fence();

CREATE TRIGGER enforce_youtube_collection_job_lease_collector_identity BEFORE INSERT OR UPDATE ON public.youtube_collection_job_leases FOR EACH ROW EXECUTE FUNCTION public.enforce_youtube_collection_job_lease_collector_identity();

CREATE TRIGGER notification_template_row_version_trigger BEFORE UPDATE ON public.notification_templates FOR EACH ROW EXECUTE FUNCTION public.notification_template_row_version();

CREATE TRIGGER youtube_collection_runtime_guard BEFORE INSERT OR DELETE OR UPDATE OR TRUNCATE ON public.youtube_collection_projection_generations FOR EACH STATEMENT EXECUTE FUNCTION public.guard_youtube_collection_runtime_bundles();

CREATE TRIGGER youtube_collection_runtime_guard BEFORE INSERT OR DELETE OR UPDATE OR TRUNCATE ON public.youtube_collection_targets FOR EACH STATEMENT EXECUTE FUNCTION public.guard_youtube_collection_runtime_bundles();

CREATE TRIGGER youtube_live_review_receipt_facts_immutable BEFORE DELETE OR UPDATE ON public.youtube_live_review_receipt_facts FOR EACH ROW EXECUTE FUNCTION public.reject_youtube_live_review_receipt_change();

CREATE TRIGGER youtube_live_review_receipts_immutable BEFORE DELETE OR UPDATE ON public.youtube_live_review_receipts FOR EACH ROW EXECUTE FUNCTION public.reject_youtube_live_review_receipt_change();

CREATE TRIGGER youtube_live_review_receipts_store_facts AFTER INSERT ON public.youtube_live_review_receipts FOR EACH ROW EXECUTE FUNCTION public.store_youtube_live_review_receipt_facts();

ALTER TABLE ONLY public.alarm_dispatch_admin_actions
    ADD CONSTRAINT alarm_dispatch_admin_actions_delivery_id_fkey FOREIGN KEY (delivery_id) REFERENCES public.alarm_dispatch_deliveries(id) ON DELETE SET NULL;

ALTER TABLE ONLY public.alarm_dispatch_deliveries
    ADD CONSTRAINT alarm_dispatch_deliveries_event_id_fkey FOREIGN KEY (event_id) REFERENCES public.alarm_dispatch_events(id) ON DELETE RESTRICT;

ALTER TABLE ONLY public.alarm_dispatch_deliveries
    ADD CONSTRAINT alarm_dispatch_deliveries_send_unit_fk FOREIGN KEY (send_unit_id) REFERENCES public.alarm_dispatch_send_units(id) ON DELETE RESTRICT;

ALTER TABLE ONLY public.alarm_dispatch_event_collisions
    ADD CONSTRAINT alarm_dispatch_event_collisions_existing_event_id_fkey FOREIGN KEY (existing_event_id) REFERENCES public.alarm_dispatch_events(id) ON DELETE SET NULL;

ALTER TABLE ONLY public.event_grade_borders
    ADD CONSTRAINT event_grade_borders_region_event_id_chapter_id_fkey FOREIGN KEY (region, event_id, chapter_id) REFERENCES public.event_grade_chapters(region, event_id, chapter_id);

ALTER TABLE ONLY public.event_grade_chapters
    ADD CONSTRAINT event_grade_chapters_region_fkey FOREIGN KEY (region) REFERENCES public.event_grade_catalogs(region);

ALTER TABLE ONLY public.event_grade_collection_leases
    ADD CONSTRAINT event_grade_collection_leases_chapter_fkey FOREIGN KEY (region, event_id, chapter_id) REFERENCES public.event_grade_chapters(region, event_id, chapter_id);

ALTER TABLE ONLY public.event_grade_collection_leases
    ADD CONSTRAINT event_grade_collection_leases_region_fkey FOREIGN KEY (region) REFERENCES public.event_grade_regions(region);

ALTER TABLE ONLY public.event_grade_consumer_offsets
    ADD CONSTRAINT event_grade_consumer_offsets_region_fkey FOREIGN KEY (region) REFERENCES public.event_grade_regions(region);

ALTER TABLE ONLY public.event_grade_observations
    ADD CONSTRAINT event_grade_observations_region_fkey FOREIGN KEY (region) REFERENCES public.event_grade_regions(region);

ALTER TABLE ONLY public.event_grade_requests
    ADD CONSTRAINT event_grade_requests_region_event_id_chapter_id_fkey FOREIGN KEY (region, event_id, chapter_id) REFERENCES public.event_grade_chapters(region, event_id, chapter_id);

ALTER TABLE ONLY public.observation_contract_generations
    ADD CONSTRAINT fk_observation_contract_kind_name FOREIGN KEY (observation_kind_id, observation_kind) REFERENCES public.source_observation_kinds(id, name) ON DELETE RESTRICT;

ALTER TABLE ONLY public.observation_contract_generations
    ADD CONSTRAINT fk_observation_contract_provider_name FOREIGN KEY (provider_id, provider) REFERENCES public.source_observation_providers(id, name) ON DELETE RESTRICT;

ALTER TABLE ONLY public.schedule_poster_changes
    ADD CONSTRAINT fk_schedule_poster_changes_post FOREIGN KEY (post_id, channel_id) REFERENCES public.schedule_poster_posts(post_id, channel_id) ON DELETE CASCADE;

ALTER TABLE ONLY public.schedule_poster_rows
    ADD CONSTRAINT fk_schedule_poster_rows_poster FOREIGN KEY (poster_id) REFERENCES public.schedule_posters(id) ON DELETE CASCADE;

ALTER TABLE ONLY public.source_observation_applications
    ADD CONSTRAINT fk_source_application_decision FOREIGN KEY (decision_id) REFERENCES public.source_observation_decisions(id) ON DELETE RESTRICT;

ALTER TABLE ONLY public.source_observation_applications
    ADD CONSTRAINT fk_source_application_entity_kind FOREIGN KEY (entity_kind_id) REFERENCES public.source_observation_entity_kinds(id) ON DELETE RESTRICT;

ALTER TABLE ONLY public.source_collection_checkpoints
    ADD CONSTRAINT fk_source_checkpoint_contract FOREIGN KEY (provider, observation_kind) REFERENCES public.observation_contract_generations(provider, observation_kind) ON DELETE RESTRICT;

ALTER TABLE ONLY public.source_observation_collisions
    ADD CONSTRAINT fk_source_observation_collision_contract FOREIGN KEY (provider, observation_kind) REFERENCES public.observation_contract_generations(provider, observation_kind) ON DELETE RESTRICT;

ALTER TABLE ONLY public.source_observations
    ADD CONSTRAINT fk_source_observation_completeness FOREIGN KEY (completeness_id) REFERENCES public.source_observation_completeness_values(id) ON DELETE RESTRICT;

ALTER TABLE ONLY public.source_observations
    ADD CONSTRAINT fk_source_observation_continuity FOREIGN KEY (continuity_id) REFERENCES public.source_observation_continuity_values(id) ON DELETE RESTRICT;

ALTER TABLE ONLY public.source_observations
    ADD CONSTRAINT fk_source_observation_contract_ids FOREIGN KEY (provider_id, observation_kind_id) REFERENCES public.observation_contract_generations(provider_id, observation_kind_id) ON DELETE RESTRICT;

ALTER TABLE ONLY public.source_observations
    ADD CONSTRAINT fk_source_observation_payload FOREIGN KEY (payload_id) REFERENCES public.source_observation_payloads(id) ON DELETE RESTRICT;

ALTER TABLE ONLY public.source_observations
    ADD CONSTRAINT fk_source_observation_provenance FOREIGN KEY (provenance_id) REFERENCES public.source_observation_provenances(id) ON DELETE RESTRICT;

ALTER TABLE ONLY public.source_observation_subject_heads
    ADD CONSTRAINT fk_source_observation_subject_head_contract FOREIGN KEY (provider, observation_kind) REFERENCES public.observation_contract_generations(provider, observation_kind) ON DELETE RESTRICT;

ALTER TABLE ONLY public.source_reconciliation_conflicts
    ADD CONSTRAINT fk_source_reconciliation_conflict_contract FOREIGN KEY (provider, observation_kind) REFERENCES public.observation_contract_generations(provider, observation_kind) ON DELETE RESTRICT;

ALTER TABLE ONLY public.youtube_channel_live_checks
    ADD CONSTRAINT fk_youtube_channel_live_checks_observation FOREIGN KEY (observation_id) REFERENCES public.source_observations(id) ON DELETE SET NULL;

ALTER TABLE ONLY public.youtube_live_reconciliation_heads
    ADD CONSTRAINT fk_youtube_live_head_pending_end FOREIGN KEY (video_id, end_candidate_observation_id) REFERENCES public.youtube_live_pending_ends(video_id, observation_id) DEFERRABLE INITIALLY DEFERRED;

ALTER TABLE ONLY public.youtube_video_availability
    ADD CONSTRAINT fk_youtube_video_availability_observation FOREIGN KEY (observation_id) REFERENCES public.source_observations(id) ON DELETE SET NULL;

ALTER TABLE ONLY public.member_schedule_card_templates
    ADD CONSTRAINT member_schedule_card_templates_member_id_fkey FOREIGN KEY (member_id) REFERENCES public.members(id) ON DELETE CASCADE;

ALTER TABLE ONLY public.notification_template_revisions
    ADD CONSTRAINT notification_template_revisions_template_id_fkey FOREIGN KEY (template_id) REFERENCES public.notification_templates(id) ON DELETE CASCADE;

ALTER TABLE ONLY public.schedule_poster_notices
    ADD CONSTRAINT schedule_poster_notices_poster_id_fkey FOREIGN KEY (poster_id) REFERENCES public.schedule_posters(id) ON DELETE CASCADE;

ALTER TABLE ONLY public.source_observation_applications
    ADD CONSTRAINT source_observation_applications_observation_id_fkey FOREIGN KEY (observation_id) REFERENCES public.source_observations(id) ON DELETE CASCADE;

ALTER TABLE ONLY public.source_observation_collisions
    ADD CONSTRAINT source_observation_collisions_existing_observation_id_fkey FOREIGN KEY (existing_observation_id) REFERENCES public.source_observations(id) ON DELETE SET NULL;

ALTER TABLE ONLY public.source_observation_queue
    ADD CONSTRAINT source_observation_queue_observation_id_fkey FOREIGN KEY (observation_id) REFERENCES public.source_observations(id) ON DELETE CASCADE;

ALTER TABLE ONLY public.source_observation_repeat_heads
    ADD CONSTRAINT source_observation_repeat_heads_observation_id_fkey FOREIGN KEY (observation_id) REFERENCES public.source_observations(id) ON DELETE CASCADE;

ALTER TABLE ONLY public.source_observation_repeats
    ADD CONSTRAINT source_observation_repeats_observation_id_fkey FOREIGN KEY (observation_id) REFERENCES public.source_observations(id) ON DELETE CASCADE;

ALTER TABLE ONLY public.source_reconciliation_conflicts
    ADD CONSTRAINT source_reconciliation_conflicts_observation_id_fkey FOREIGN KEY (observation_id) REFERENCES public.source_observations(id) ON DELETE SET NULL;

ALTER TABLE ONLY public.youtube_broadcast_type_decisions
    ADD CONSTRAINT youtube_broadcast_type_decisions_video_id_fkey FOREIGN KEY (video_id) REFERENCES public.youtube_live_sessions(video_id) ON DELETE CASCADE;

ALTER TABLE ONLY public.youtube_channel_photo_variants
    ADD CONSTRAINT youtube_channel_photo_variants_observation_id_fkey FOREIGN KEY (observation_id) REFERENCES public.source_observations(id) ON DELETE SET NULL;

ALTER TABLE ONLY public.youtube_channel_profile_evidence
    ADD CONSTRAINT youtube_channel_profile_evidence_observation_id_fkey FOREIGN KEY (observation_id) REFERENCES public.source_observations(id) ON DELETE SET NULL;

ALTER TABLE ONLY public.youtube_collection_job_leases
    ADD CONSTRAINT youtube_collection_job_leases_projection_generation_fkey FOREIGN KEY (projection_generation) REFERENCES public.youtube_collection_projection_generations(generation) ON DELETE RESTRICT;

ALTER TABLE ONLY public.youtube_collection_target_reasons
    ADD CONSTRAINT youtube_collection_target_rea_projection_generation_subjec_fkey FOREIGN KEY (projection_generation, subject_key, observation_kind) REFERENCES public.youtube_collection_targets(projection_generation, subject_key, observation_kind) ON DELETE CASCADE;

ALTER TABLE ONLY public.youtube_collection_targets
    ADD CONSTRAINT youtube_collection_targets_projection_generation_fkey FOREIGN KEY (projection_generation) REFERENCES public.youtube_collection_projection_generations(generation) ON DELETE CASCADE;

ALTER TABLE ONLY public.youtube_content_absence_slots
    ADD CONSTRAINT youtube_content_absence_slots_observation_id_fkey FOREIGN KEY (observation_id) REFERENCES public.source_observations(id) ON DELETE SET NULL;

ALTER TABLE ONLY public.youtube_content_evidence_clocks
    ADD CONSTRAINT youtube_content_evidence_clock_last_absence_observation_id_fkey FOREIGN KEY (last_absence_observation_id) REFERENCES public.source_observations(id) ON DELETE SET NULL;

ALTER TABLE ONLY public.youtube_content_evidence_clocks
    ADD CONSTRAINT youtube_content_evidence_clocks_video_id_fkey FOREIGN KEY (video_id) REFERENCES public.youtube_videos(video_id) ON DELETE CASCADE;

ALTER TABLE ONLY public.youtube_live_review_receipt_facts
    ADD CONSTRAINT youtube_live_review_receipt_facts_receipt_id_fkey FOREIGN KEY (receipt_id) REFERENCES public.youtube_live_review_receipts(receipt_id);

ALTER TABLE ONLY public.youtube_live_session_application_heads
    ADD CONSTRAINT youtube_live_session_application_heads_observation_id_fkey FOREIGN KEY (observation_id) REFERENCES public.source_observations(id) ON DELETE CASCADE;

ALTER TABLE ONLY public.youtube_live_time_finalizations
    ADD CONSTRAINT youtube_live_time_finalizations_observation_id_fkey FOREIGN KEY (observation_id) REFERENCES public.source_observations(id) ON DELETE SET NULL;

ALTER TABLE ONLY public.youtube_live_time_finalizations
    ADD CONSTRAINT youtube_live_time_finalizations_video_id_fkey FOREIGN KEY (video_id) REFERENCES public.youtube_live_sessions(video_id) ON DELETE CASCADE;

ALTER TABLE ONLY public.youtube_notification_delivery
    ADD CONSTRAINT youtube_notification_delivery_outbox_id_fkey FOREIGN KEY (outbox_id) REFERENCES public.youtube_notification_outbox(id) ON DELETE CASCADE;

ALTER TABLE ONLY public.youtube_notification_delivery
    ADD CONSTRAINT youtube_notification_delivery_send_request_id_fkey FOREIGN KEY (send_request_id) REFERENCES public.youtube_notification_send_request(base_id);

REVOKE ALL ON FUNCTION public.alarm_dispatch_closeout_snapshot(p_delivery_id bigint) FROM PUBLIC;
REVOKE ALL ON FUNCTION public.assert_source_observation_payload_count(actual bigint, expected bigint) FROM PUBLIC;
REVOKE ALL ON FUNCTION public.assert_source_observation_payload_match(requested_id bigint, stored_payload jsonb, expected_payload jsonb) FROM PUBLIC;
REVOKE ALL ON FUNCTION public.collector_session_instance() FROM PUBLIC;
REVOKE ALL ON FUNCTION public.delete_retired_youtube_collection_job_leases(requested_cutoff timestamp with time zone, requested_limit integer) FROM PUBLIC;
REVOKE ALL ON FUNCTION public.delete_retired_youtube_projection_batch(requested_cutoff timestamp with time zone, requested_limit integer) FROM PUBLIC;
REVOKE ALL ON FUNCTION public.delete_source_collection_checkpoint_retention_batch(requested_cutoff timestamp with time zone, requested_limit integer) FROM PUBLIC;
REVOKE ALL ON FUNCTION public.delete_source_observation_payload_batch(requested_cutoff timestamp with time zone, requested_limit integer) FROM PUBLIC;
REVOKE ALL ON FUNCTION public.delete_source_observation_provenance_batch(requested_limit integer) FROM PUBLIC;
REVOKE ALL ON FUNCTION public.delete_source_observation_repeat_window(requested_cutoff timestamp with time zone, requested_limit integer, OUT deleted_count integer, OUT passed integer, OUT traversal_completed boolean) FROM PUBLIC;
REVOKE ALL ON FUNCTION public.delete_source_observation_retention_batch(requested_kinds text[], requested_cutoffs timestamp with time zone[], requested_limit integer) FROM PUBLIC;
REVOKE ALL ON FUNCTION public.delete_source_observation_retention_window(requested_kinds text[], requested_cutoffs timestamp with time zone[], requested_limit integer, OUT deleted_ids bigint[], OUT passed integer, OUT traversal_completed boolean) FROM PUBLIC;
REVOKE ALL ON FUNCTION public.delete_youtube_channel_photo_variant_retention_batch(requested_cutoff timestamp with time zone, requested_limit integer) FROM PUBLIC;
REVOKE ALL ON FUNCTION public.delete_youtube_channel_profile_evidence_retention_batch(requested_cutoff timestamp with time zone, requested_limit integer) FROM PUBLIC;
REVOKE ALL ON FUNCTION public.delete_youtube_content_absence_slot_retention_batch(requested_cutoff timestamp with time zone, requested_limit integer) FROM PUBLIC;
REVOKE ALL ON FUNCTION public.delete_youtube_live_absence_slot_retention_batch(requested_cutoff timestamp with time zone, requested_limit integer) FROM PUBLIC;
REVOKE ALL ON FUNCTION public.enforce_source_observation_collector_fence() FROM PUBLIC;
REVOKE ALL ON FUNCTION public.enforce_source_observation_collision_collector_identity() FROM PUBLIC;
REVOKE ALL ON FUNCTION public.enforce_source_observation_provenance_collector_identity() FROM PUBLIC;
REVOKE ALL ON FUNCTION public.enforce_source_observation_queue_collector_fence() FROM PUBLIC;
REVOKE ALL ON FUNCTION public.enforce_youtube_collection_job_lease_collector_identity() FROM PUBLIC;
REVOKE ALL ON FUNCTION public.event_grade_claim_catalog(p_region text, p_owner text, p_ttl_ms integer) FROM PUBLIC;
REVOKE ALL ON FUNCTION public.event_grade_claim_cutoffs(p_region text, p_owner text, p_ttl_ms integer, p_limit integer) FROM PUBLIC;
REVOKE ALL ON FUNCTION public.event_grade_collector_owner(p_owner text) FROM PUBLIC;
REVOKE ALL ON FUNCTION public.event_grade_publish(p_job_key text, p_owner text, p_epoch bigint, p_started_at timestamp with time zone, p_observed_at timestamp with time zone, p_payload jsonb) FROM PUBLIC;
REVOKE ALL ON FUNCTION public.event_grade_release(p_job_key text, p_owner text, p_epoch bigint) FROM PUBLIC;
REVOKE ALL ON FUNCTION public.guard_youtube_collection_runtime_bundles() FROM PUBLIC;
REVOKE ALL ON FUNCTION public.lock_current_youtube_collection_projection() FROM PUBLIC;
REVOKE ALL ON FUNCTION public.lock_observation_contract(requested_provider text, requested_observation_kind text) FROM PUBLIC;
REVOKE ALL ON FUNCTION public.lock_source_observation(requested_observation_id bigint) FROM PUBLIC;
REVOKE ALL ON FUNCTION public.lock_source_observation_identity(requested_provider text, requested_observation_kind text, requested_subject_key text, requested_observation_key text, requested_schema_version smallint, requested_contract_generation bigint) FROM PUBLIC;
REVOKE ALL ON FUNCTION public.lock_source_observation_payload(requested_kind text, requested_version smallint, requested_digest bytea, expected_payload jsonb) FROM PUBLIC;
REVOKE ALL ON FUNCTION public.lock_youtube_collection_runtime_bundles() FROM PUBLIC;
REVOKE ALL ON FUNCTION public.lock_youtube_live_runtime_state() FROM PUBLIC;
REVOKE ALL ON FUNCTION public.lock_youtube_live_runtime_state_shared() FROM PUBLIC;
REVOKE ALL ON FUNCTION public.record_alarm_dispatch_closeout(p_receipt_id uuid, p_addressed_delivery_id bigint, p_expected_target_ids bigint[], p_expected_sha256 text, p_operator_id text, p_reason text) FROM PUBLIC;
REVOKE ALL ON FUNCTION public.record_youtube_live_review(p_receipt_id uuid, p_video_id text, p_expected_sha256 text, p_operator_id text, p_reason text) FROM PUBLIC;
REVOKE ALL ON FUNCTION public.refresh_youtube_live_runtime_state(p_video_ids text[]) FROM PUBLIC;
REVOKE ALL ON FUNCTION public.reject_youtube_live_review_receipt_change() FROM PUBLIC;
REVOKE ALL ON FUNCTION public.require_source_observation_payload(requested_id bigint, requested_kind text, requested_version smallint, actual_kind text, actual_version smallint, actual_profile text, actual_digest bytea, actual_payload jsonb) FROM PUBLIC;
REVOKE ALL ON FUNCTION public.source_observation_decision_id(requested_name text) FROM PUBLIC;
REVOKE ALL ON FUNCTION public.source_observation_entity_kind_id(requested_name text) FROM PUBLIC;
REVOKE ALL ON FUNCTION public.source_observation_provenance_id(requested_job_key text, requested_collector_instance text, requested_collection_job_kind text) FROM PUBLIC;
REVOKE ALL ON FUNCTION public.source_observation_retention_protected(requested_id bigint) FROM PUBLIC;
REVOKE ALL ON FUNCTION public.source_observation_retention_protected_ids(requested_ids bigint[]) FROM PUBLIC;
REVOKE ALL ON FUNCTION public.store_youtube_live_review_receipt_facts() FROM PUBLIC;
REVOKE ALL ON FUNCTION public.youtube_collection_job_candidates(p_generation bigint, p_kinds text[], p_provider text, p_job_kind text, p_excluded text[], p_limit integer) FROM PUBLIC;
REVOKE ALL ON FUNCTION public.youtube_collection_job_global_candidates(p_generation bigint, p_kinds text[], p_exact_subject boolean, p_subject_key text, p_job_key text, p_excluded text[]) FROM PUBLIC;
REVOKE ALL ON FUNCTION public.youtube_collection_membership_valid(requested_kinds text[], requested_exact_subject boolean, requested_subject_key text, requested_target_count integer, requested_generation bigint) FROM PUBLIC;
REVOKE ALL ON FUNCTION public.youtube_live_review_current_facts(p_video_ids text[]) FROM PUBLIC;
REVOKE ALL ON FUNCTION public.youtube_live_review_current_receipt(p_video_id text) FROM PUBLIC;
REVOKE ALL ON FUNCTION public.youtube_live_review_current_receipts(p_video_ids text[]) FROM PUBLIC;
REVOKE ALL ON FUNCTION public.youtube_live_review_receipt_semantic_facts(p_snapshot jsonb) FROM PUBLIC;
REVOKE ALL ON FUNCTION public.youtube_live_review_semantic_facts(p_snapshot jsonb) FROM PUBLIC;
REVOKE ALL ON FUNCTION public.youtube_live_review_snapshot(p_video_id text) FROM PUBLIC;
REVOKE ALL ON FUNCTION public.youtube_live_review_source_facts(p_session_video_id text, p_session_channel_id text, p_session_status text, p_session_lifecycle_origin text, p_session_title text, p_session_topic_id text, p_session_is_premiere boolean, p_session_scheduled_start_time timestamp with time zone, p_session_started_at timestamp with time zone, p_session_ended_at timestamp with time zone, p_session_live_first_seen_at timestamp with time zone, p_head_video_id text, p_head_status text, p_head_last_upcoming_positive_at timestamp with time zone, p_head_last_upcoming_positive_seen_at timestamp with time zone, p_head_last_live_positive_at timestamp with time zone, p_head_last_live_positive_seen_at timestamp with time zone, p_head_last_end_evidence_at timestamp with time zone, p_head_last_complete_absence_at timestamp with time zone, p_head_last_absence_scheduled_for timestamp with time zone, p_head_first_absence_scheduled_for timestamp with time zone, p_head_second_absence_scheduled_for timestamp with time zone, p_head_consecutive_absence_slots smallint, p_head_last_absence_observation_id bigint, p_head_end_candidate_kind text, p_head_end_candidate_observation_id bigint, p_head_ended_at timestamp with time zone, p_head_end_reason text, p_pending_video_id text, p_pending_channel_id text, p_pending_kind text, p_pending_observation_id bigint, p_pending_effective_at timestamp with time zone, p_pending_scheduled_for timestamp with time zone, p_pending_ended_at timestamp with time zone, p_pending_negative_eligible boolean, p_pending_scope_covers boolean, p_availability_availability text) FROM PUBLIC;
REVOKE ALL ON FUNCTION public.youtube_schedule_collabo_talent_names_valid(names text[]) FROM PUBLIC;

DO $acl$
BEGIN
    IF EXISTS (SELECT FROM pg_catalog.pg_roles WHERE rolname = 'hololive_runtime') THEN
        REVOKE EXECUTE ON FUNCTION public.guard_youtube_collection_runtime_bundles() FROM hololive_runtime;
        REVOKE EXECUTE ON FUNCTION public.record_youtube_live_review(uuid,text,text,text,text) FROM hololive_runtime;
        REVOKE SELECT, UPDATE, USAGE ON SEQUENCE public.source_observation_collisions_id_seq FROM hololive_runtime;
        REVOKE SELECT, UPDATE, USAGE ON SEQUENCE public.source_observation_payloads_id_seq FROM hololive_runtime;
        REVOKE SELECT, UPDATE, USAGE ON SEQUENCE public.source_observations_id_seq FROM hololive_runtime;
        REVOKE UPDATE ON SEQUENCE public.source_reconciliation_conflicts_id_seq FROM hololive_runtime;
        REVOKE UPDATE ON SEQUENCE public.youtube_collection_projection_generations_generation_seq FROM hololive_runtime;
        REVOKE INSERT, UPDATE, DELETE, TRUNCATE, REFERENCES, TRIGGER, MAINTAIN ON TABLE public.observation_contract_generations FROM hololive_runtime;
        REVOKE INSERT, SELECT, UPDATE, DELETE, TRUNCATE, REFERENCES, TRIGGER, MAINTAIN ON TABLE public.source_collection_checkpoints FROM hololive_runtime;
        REVOKE UPDATE, DELETE, TRUNCATE, REFERENCES, TRIGGER, MAINTAIN ON TABLE public.source_observation_applications FROM hololive_runtime;
        REVOKE INSERT, UPDATE, TRUNCATE, REFERENCES, TRIGGER, MAINTAIN ON TABLE public.source_observation_collisions FROM hololive_runtime;
        REVOKE DELETE, TRUNCATE, REFERENCES, TRIGGER, MAINTAIN ON TABLE public.source_observation_consumer_offsets FROM hololive_runtime;
        REVOKE INSERT, SELECT, UPDATE, DELETE, TRUNCATE, REFERENCES, TRIGGER, MAINTAIN ON TABLE public.source_observation_payload_gc_state FROM hololive_runtime;
        REVOKE INSERT, UPDATE, DELETE, TRUNCATE, REFERENCES, TRIGGER, MAINTAIN ON TABLE public.source_observation_payloads FROM hololive_runtime;
        REVOKE TRUNCATE, REFERENCES, TRIGGER, MAINTAIN ON TABLE public.source_observation_queue FROM hololive_runtime;
        REVOKE UPDATE, DELETE, TRUNCATE ON TABLE public.source_observation_replay_epoch FROM hololive_runtime;
        REVOKE INSERT, SELECT, UPDATE, DELETE, TRUNCATE, REFERENCES, TRIGGER, MAINTAIN ON TABLE public.source_observation_retention_state FROM hololive_runtime;
        REVOKE DELETE, TRUNCATE, REFERENCES, TRIGGER, MAINTAIN ON TABLE public.source_observation_subject_heads FROM hololive_runtime;
        REVOKE INSERT, UPDATE, TRUNCATE, REFERENCES, TRIGGER, MAINTAIN ON TABLE public.source_observations FROM hololive_runtime;
        REVOKE UPDATE, TRUNCATE, REFERENCES, TRIGGER, MAINTAIN ON TABLE public.source_reconciliation_conflicts FROM hololive_runtime;
        REVOKE DELETE, TRUNCATE, REFERENCES, TRIGGER, MAINTAIN ON TABLE public.youtube_channel_live_checks FROM hololive_runtime;
        REVOKE DELETE, TRUNCATE, REFERENCES, TRIGGER, MAINTAIN ON TABLE public.youtube_channel_photo_heads FROM hololive_runtime;
        REVOKE DELETE, TRUNCATE, REFERENCES, TRIGGER, MAINTAIN ON TABLE public.youtube_channel_photo_variants FROM hololive_runtime;
        REVOKE DELETE, TRUNCATE, REFERENCES, TRIGGER, MAINTAIN ON TABLE public.youtube_channel_profile_evidence FROM hololive_runtime;
        REVOKE DELETE, TRUNCATE, REFERENCES, TRIGGER, MAINTAIN ON TABLE public.youtube_channel_profile_heads FROM hololive_runtime;
        REVOKE INSERT, UPDATE, DELETE, TRUNCATE, REFERENCES, TRIGGER, MAINTAIN ON TABLE public.youtube_collection_job_leases FROM hololive_runtime;
        REVOKE TRUNCATE, REFERENCES, TRIGGER, MAINTAIN ON TABLE public.youtube_collection_projection_generations FROM hololive_runtime;
        REVOKE INSERT, UPDATE, DELETE, TRUNCATE, REFERENCES, TRIGGER, MAINTAIN ON TABLE public.youtube_collection_runtime_kinds FROM hololive_runtime;
        REVOKE TRUNCATE, REFERENCES, TRIGGER, MAINTAIN ON TABLE public.youtube_collection_target_reasons FROM hololive_runtime;
        REVOKE TRUNCATE, REFERENCES, TRIGGER, MAINTAIN ON TABLE public.youtube_collection_targets FROM hololive_runtime;
        REVOKE DELETE, TRUNCATE, REFERENCES, TRIGGER, MAINTAIN ON TABLE public.youtube_content_absence_slots FROM hololive_runtime;
        REVOKE DELETE, TRUNCATE, REFERENCES, TRIGGER, MAINTAIN ON TABLE public.youtube_content_channel_heads FROM hololive_runtime;
        REVOKE DELETE, TRUNCATE, REFERENCES, TRIGGER, MAINTAIN ON TABLE public.youtube_content_evidence_clocks FROM hololive_runtime;
        REVOKE UPDATE, DELETE, TRUNCATE, REFERENCES, TRIGGER, MAINTAIN ON TABLE public.youtube_live_absence_slots FROM hololive_runtime;
        REVOKE TRUNCATE, REFERENCES, TRIGGER, MAINTAIN ON TABLE public.youtube_live_pending_ends FROM hololive_runtime;
        REVOKE DELETE, TRUNCATE, REFERENCES, TRIGGER, MAINTAIN ON TABLE public.youtube_live_reconciliation_heads FROM hololive_runtime;
        REVOKE INSERT, UPDATE, DELETE, TRUNCATE, REFERENCES, TRIGGER, MAINTAIN ON TABLE public.youtube_live_review_receipt_facts FROM hololive_runtime;
        REVOKE INSERT, UPDATE, DELETE, TRUNCATE, REFERENCES, TRIGGER, MAINTAIN ON TABLE public.youtube_live_review_receipts FROM hololive_runtime;
        REVOKE INSERT, UPDATE, DELETE, TRUNCATE, REFERENCES, TRIGGER, MAINTAIN ON TABLE public.youtube_live_runtime_state FROM hololive_runtime;
        REVOKE DELETE, TRUNCATE, REFERENCES, TRIGGER, MAINTAIN ON TABLE public.youtube_live_time_finalizations FROM hololive_runtime;
        REVOKE DELETE, TRUNCATE, REFERENCES, TRIGGER, MAINTAIN ON TABLE public.youtube_schedule_items FROM hololive_runtime;
        REVOKE DELETE, TRUNCATE, REFERENCES, TRIGGER, MAINTAIN ON TABLE public.youtube_video_availability FROM hololive_runtime;
        GRANT ALL ON FUNCTION public.delete_retired_youtube_collection_job_leases(requested_cutoff timestamp with time zone, requested_limit integer) TO hololive_runtime;
        GRANT ALL ON FUNCTION public.delete_retired_youtube_projection_batch(requested_cutoff timestamp with time zone, requested_limit integer) TO hololive_runtime;
        GRANT ALL ON FUNCTION public.delete_source_collection_checkpoint_retention_batch(requested_cutoff timestamp with time zone, requested_limit integer) TO hololive_runtime;
        GRANT ALL ON FUNCTION public.delete_source_observation_payload_batch(requested_cutoff timestamp with time zone, requested_limit integer) TO hololive_runtime;
        GRANT ALL ON FUNCTION public.delete_source_observation_provenance_batch(requested_limit integer) TO hololive_runtime;
        GRANT ALL ON FUNCTION public.delete_source_observation_retention_batch(requested_kinds text[], requested_cutoffs timestamp with time zone[], requested_limit integer) TO hololive_runtime;
        GRANT ALL ON FUNCTION public.delete_source_observation_retention_window(requested_kinds text[], requested_cutoffs timestamp with time zone[], requested_limit integer, OUT deleted_ids bigint[], OUT passed integer, OUT traversal_completed boolean) TO hololive_runtime;
        GRANT ALL ON FUNCTION public.delete_youtube_channel_photo_variant_retention_batch(requested_cutoff timestamp with time zone, requested_limit integer) TO hololive_runtime;
        GRANT ALL ON FUNCTION public.delete_youtube_channel_profile_evidence_retention_batch(requested_cutoff timestamp with time zone, requested_limit integer) TO hololive_runtime;
        GRANT ALL ON FUNCTION public.delete_youtube_content_absence_slot_retention_batch(requested_cutoff timestamp with time zone, requested_limit integer) TO hololive_runtime;
        GRANT ALL ON FUNCTION public.delete_youtube_live_absence_slot_retention_batch(requested_cutoff timestamp with time zone, requested_limit integer) TO hololive_runtime;
        GRANT ALL ON FUNCTION public.lock_source_observation(requested_observation_id bigint) TO hololive_runtime;
        GRANT ALL ON FUNCTION public.lock_youtube_collection_runtime_bundles() TO hololive_runtime;
        GRANT ALL ON FUNCTION public.lock_youtube_live_runtime_state() TO hololive_runtime;
        GRANT ALL ON FUNCTION public.lock_youtube_live_runtime_state_shared() TO hololive_runtime;
        GRANT ALL ON FUNCTION public.refresh_youtube_live_runtime_state(p_video_ids text[]) TO hololive_runtime;
        GRANT ALL ON FUNCTION public.require_source_observation_payload(requested_id bigint, requested_kind text, requested_version smallint, actual_kind text, actual_version smallint, actual_profile text, actual_digest bytea, actual_payload jsonb) TO hololive_runtime;
        GRANT ALL ON FUNCTION public.source_observation_decision_id(requested_name text) TO hololive_runtime;
        GRANT ALL ON FUNCTION public.source_observation_entity_kind_id(requested_name text) TO hololive_runtime;
        GRANT ALL ON FUNCTION public.source_observation_retention_protected(requested_id bigint) TO hololive_runtime;
        GRANT ALL ON FUNCTION public.source_observation_retention_protected_ids(requested_ids bigint[]) TO hololive_runtime;
        GRANT ALL ON FUNCTION public.youtube_live_review_current_facts(p_video_ids text[]) TO hololive_runtime;
        GRANT ALL ON FUNCTION public.youtube_live_review_current_receipt(p_video_id text) TO hololive_runtime;
        GRANT ALL ON FUNCTION public.youtube_live_review_current_receipts(p_video_ids text[]) TO hololive_runtime;
        GRANT ALL ON FUNCTION public.youtube_live_review_semantic_facts(p_snapshot jsonb) TO hololive_runtime;
        GRANT ALL ON FUNCTION public.youtube_live_review_snapshot(p_video_id text) TO hololive_runtime;
        GRANT ALL ON FUNCTION public.youtube_live_review_source_facts(p_session_video_id text, p_session_channel_id text, p_session_status text, p_session_lifecycle_origin text, p_session_title text, p_session_topic_id text, p_session_is_premiere boolean, p_session_scheduled_start_time timestamp with time zone, p_session_started_at timestamp with time zone, p_session_ended_at timestamp with time zone, p_session_live_first_seen_at timestamp with time zone, p_head_video_id text, p_head_status text, p_head_last_upcoming_positive_at timestamp with time zone, p_head_last_upcoming_positive_seen_at timestamp with time zone, p_head_last_live_positive_at timestamp with time zone, p_head_last_live_positive_seen_at timestamp with time zone, p_head_last_end_evidence_at timestamp with time zone, p_head_last_complete_absence_at timestamp with time zone, p_head_last_absence_scheduled_for timestamp with time zone, p_head_first_absence_scheduled_for timestamp with time zone, p_head_second_absence_scheduled_for timestamp with time zone, p_head_consecutive_absence_slots smallint, p_head_last_absence_observation_id bigint, p_head_end_candidate_kind text, p_head_end_candidate_observation_id bigint, p_head_ended_at timestamp with time zone, p_head_end_reason text, p_pending_video_id text, p_pending_channel_id text, p_pending_kind text, p_pending_observation_id bigint, p_pending_effective_at timestamp with time zone, p_pending_scheduled_for timestamp with time zone, p_pending_ended_at timestamp with time zone, p_pending_negative_eligible boolean, p_pending_scope_covers boolean, p_availability_availability text) TO hololive_runtime;
        GRANT ALL ON FUNCTION public.youtube_schedule_collabo_talent_names_valid(names text[]) TO hololive_runtime;
        GRANT SELECT ON TABLE public.observation_contract_generations TO hololive_runtime;
        GRANT SELECT,INSERT ON TABLE public.source_observation_applications TO hololive_runtime;
        GRANT SELECT,DELETE ON TABLE public.source_observation_collisions TO hololive_runtime;
        GRANT SELECT,INSERT,UPDATE ON TABLE public.source_observation_consumer_offsets TO hololive_runtime;
        GRANT SELECT ON TABLE public.source_observation_decisions TO hololive_runtime;
        GRANT SELECT ON TABLE public.source_observation_entity_kinds TO hololive_runtime;
        GRANT SELECT ON TABLE public.source_observation_payloads TO hololive_runtime;
        GRANT SELECT ON TABLE public.source_observation_provenances TO hololive_runtime;
        GRANT SELECT,INSERT,DELETE,UPDATE ON TABLE public.source_observation_queue TO hololive_runtime;
        GRANT SELECT,INSERT ON TABLE public.source_observation_replay_epoch TO hololive_runtime;
        GRANT SELECT,INSERT,UPDATE ON TABLE public.source_observation_subject_heads TO hololive_runtime;
        GRANT SELECT,DELETE ON TABLE public.source_observations TO hololive_runtime;
        GRANT SELECT,INSERT,DELETE ON TABLE public.source_reconciliation_conflicts TO hololive_runtime;
        GRANT SELECT,USAGE ON SEQUENCE public.source_reconciliation_conflicts_id_seq TO hololive_runtime;
        GRANT SELECT,INSERT,UPDATE ON TABLE public.youtube_channel_live_checks TO hololive_runtime;
        GRANT SELECT,INSERT,UPDATE ON TABLE public.youtube_channel_photo_heads TO hololive_runtime;
        GRANT SELECT,INSERT,UPDATE ON TABLE public.youtube_channel_photo_variants TO hololive_runtime;
        GRANT SELECT,INSERT,UPDATE ON TABLE public.youtube_channel_profile_evidence TO hololive_runtime;
        GRANT SELECT,INSERT,UPDATE ON TABLE public.youtube_channel_profile_heads TO hololive_runtime;
        GRANT SELECT,INSERT,UPDATE ON TABLE public.youtube_channel_profiles TO hololive_runtime;
        GRANT SELECT ON TABLE public.youtube_collection_job_leases TO hololive_runtime;
        GRANT SELECT,INSERT,DELETE,UPDATE ON TABLE public.youtube_collection_projection_generations TO hololive_runtime;
        GRANT SELECT,USAGE ON SEQUENCE public.youtube_collection_projection_generations_generation_seq TO hololive_runtime;
        GRANT SELECT ON TABLE public.youtube_collection_runtime_kinds TO hololive_runtime;
        GRANT SELECT,INSERT,DELETE,UPDATE ON TABLE public.youtube_collection_target_reasons TO hololive_runtime;
        GRANT SELECT,INSERT,DELETE,UPDATE ON TABLE public.youtube_collection_targets TO hololive_runtime;
        GRANT SELECT,INSERT,UPDATE ON TABLE public.youtube_content_absence_slots TO hololive_runtime;
        GRANT SELECT,INSERT,UPDATE ON TABLE public.youtube_content_channel_heads TO hololive_runtime;
        GRANT SELECT,INSERT,UPDATE ON TABLE public.youtube_content_evidence_clocks TO hololive_runtime;
        GRANT SELECT,INSERT ON TABLE public.youtube_live_absence_slots TO hololive_runtime;
        GRANT SELECT,INSERT,DELETE,UPDATE ON TABLE public.youtube_live_pending_ends TO hololive_runtime;
        GRANT SELECT,INSERT,UPDATE ON TABLE public.youtube_live_reconciliation_heads TO hololive_runtime;
        GRANT SELECT ON TABLE public.youtube_live_review_receipt_facts TO hololive_runtime;
        GRANT SELECT ON TABLE public.youtube_live_review_receipts TO hololive_runtime;
        GRANT SELECT ON TABLE public.youtube_live_runtime_state TO hololive_runtime;
        GRANT SELECT,INSERT,UPDATE ON TABLE public.youtube_live_sessions TO hololive_runtime;
        GRANT SELECT,INSERT,UPDATE ON TABLE public.youtube_live_time_finalizations TO hololive_runtime;
        GRANT SELECT,INSERT,UPDATE ON TABLE public.youtube_schedule_items TO hololive_runtime;
        GRANT SELECT,INSERT,UPDATE ON TABLE public.youtube_video_availability TO hololive_runtime;
    END IF;
    IF EXISTS (SELECT FROM pg_catalog.pg_roles WHERE rolname = 'hololive_scraper') THEN
        REVOKE EXECUTE ON FUNCTION public.guard_youtube_collection_runtime_bundles() FROM hololive_scraper;
        REVOKE EXECUTE ON FUNCTION public.lock_youtube_collection_runtime_bundles() FROM hololive_scraper;
        REVOKE EXECUTE ON FUNCTION public.lock_youtube_live_runtime_state() FROM hololive_scraper;
        REVOKE EXECUTE ON FUNCTION public.lock_youtube_live_runtime_state_shared() FROM hololive_scraper;
        REVOKE EXECUTE ON FUNCTION public.record_youtube_live_review(uuid,text,text,text,text) FROM hololive_scraper;
        REVOKE EXECUTE ON FUNCTION public.refresh_youtube_live_runtime_state(text[]) FROM hololive_scraper;
        REVOKE EXECUTE ON FUNCTION public.youtube_live_review_current_facts(text[]) FROM hololive_scraper;
        REVOKE EXECUTE ON FUNCTION public.youtube_live_review_current_receipt(text) FROM hololive_scraper;
        REVOKE EXECUTE ON FUNCTION public.youtube_live_review_current_receipts(text[]) FROM hololive_scraper;
        REVOKE EXECUTE ON FUNCTION public.youtube_live_review_semantic_facts(jsonb) FROM hololive_scraper;
        REVOKE EXECUTE ON FUNCTION public.youtube_live_review_snapshot(text) FROM hololive_scraper;
        REVOKE EXECUTE ON FUNCTION public.youtube_live_review_source_facts(text,text,text,text,text,text,boolean,timestamp with time zone,timestamp with time zone,timestamp with time zone,timestamp with time zone,text,text,timestamp with time zone,timestamp with time zone,timestamp with time zone,timestamp with time zone,timestamp with time zone,timestamp with time zone,timestamp with time zone,timestamp with time zone,timestamp with time zone,smallint,bigint,text,bigint,timestamp with time zone,text,text,text,text,bigint,timestamp with time zone,timestamp with time zone,timestamp with time zone,boolean,boolean,text) FROM hololive_scraper;
        REVOKE UPDATE ON SEQUENCE public.source_observation_collisions_id_seq FROM hololive_scraper;
        REVOKE UPDATE ON SEQUENCE public.source_observation_payloads_id_seq FROM hololive_scraper;
        REVOKE UPDATE ON SEQUENCE public.source_observations_id_seq FROM hololive_scraper;
        REVOKE SELECT, UPDATE, USAGE ON SEQUENCE public.source_reconciliation_conflicts_id_seq FROM hololive_scraper;
        REVOKE SELECT, UPDATE, USAGE ON SEQUENCE public.youtube_collection_projection_generations_generation_seq FROM hololive_scraper;
        REVOKE INSERT, SELECT, UPDATE, DELETE, TRUNCATE, REFERENCES, TRIGGER, MAINTAIN ON TABLE public.alarms FROM hololive_scraper;
        REVOKE INSERT, UPDATE, DELETE, TRUNCATE, REFERENCES, TRIGGER, MAINTAIN ON TABLE public.observation_contract_generations FROM hololive_scraper;
        REVOKE DELETE, TRUNCATE, REFERENCES, TRIGGER, MAINTAIN ON TABLE public.source_collection_checkpoints FROM hololive_scraper;
        REVOKE INSERT, SELECT, UPDATE, DELETE, TRUNCATE, REFERENCES, TRIGGER, MAINTAIN ON TABLE public.source_observation_applications FROM hololive_scraper;
        REVOKE SELECT, UPDATE, DELETE, TRUNCATE, REFERENCES, TRIGGER, MAINTAIN ON TABLE public.source_observation_collisions FROM hololive_scraper;
        REVOKE INSERT, SELECT, UPDATE, DELETE, TRUNCATE, REFERENCES, TRIGGER, MAINTAIN ON TABLE public.source_observation_consumer_offsets FROM hololive_scraper;
        REVOKE INSERT, SELECT, UPDATE, DELETE, TRUNCATE, REFERENCES, TRIGGER, MAINTAIN ON TABLE public.source_observation_payload_gc_state FROM hololive_scraper;
        REVOKE UPDATE, DELETE, TRUNCATE, REFERENCES, TRIGGER, MAINTAIN ON TABLE public.source_observation_payloads FROM hololive_scraper;
        REVOKE UPDATE, DELETE, TRUNCATE, REFERENCES, TRIGGER, MAINTAIN ON TABLE public.source_observation_queue FROM hololive_scraper;
        REVOKE INSERT, SELECT, UPDATE, DELETE, TRUNCATE, REFERENCES, TRIGGER, MAINTAIN ON TABLE public.source_observation_replay_epoch FROM hololive_scraper;
        REVOKE INSERT, SELECT, UPDATE, DELETE, TRUNCATE, REFERENCES, TRIGGER, MAINTAIN ON TABLE public.source_observation_retention_state FROM hololive_scraper;
        REVOKE INSERT, SELECT, UPDATE, DELETE, TRUNCATE, REFERENCES, TRIGGER, MAINTAIN ON TABLE public.source_observation_subject_heads FROM hololive_scraper;
        REVOKE UPDATE, DELETE, TRUNCATE, REFERENCES, TRIGGER, MAINTAIN ON TABLE public.source_observations FROM hololive_scraper;
        REVOKE INSERT, SELECT, UPDATE, DELETE, TRUNCATE, REFERENCES, TRIGGER, MAINTAIN ON TABLE public.source_reconciliation_conflicts FROM hololive_scraper;
        REVOKE INSERT, SELECT, UPDATE, DELETE, TRUNCATE, REFERENCES, TRIGGER, MAINTAIN ON TABLE public.youtube_channel_live_checks FROM hololive_scraper;
        REVOKE INSERT, SELECT, UPDATE, DELETE, TRUNCATE, REFERENCES, TRIGGER, MAINTAIN ON TABLE public.youtube_channel_photo_heads FROM hololive_scraper;
        REVOKE INSERT, SELECT, UPDATE, DELETE, TRUNCATE, REFERENCES, TRIGGER, MAINTAIN ON TABLE public.youtube_channel_photo_variants FROM hololive_scraper;
        REVOKE INSERT, SELECT, UPDATE, DELETE, TRUNCATE, REFERENCES, TRIGGER, MAINTAIN ON TABLE public.youtube_channel_profile_evidence FROM hololive_scraper;
        REVOKE INSERT, SELECT, UPDATE, DELETE, TRUNCATE, REFERENCES, TRIGGER, MAINTAIN ON TABLE public.youtube_channel_profile_heads FROM hololive_scraper;
        REVOKE DELETE, TRUNCATE, REFERENCES, TRIGGER, MAINTAIN ON TABLE public.youtube_collection_job_leases FROM hololive_scraper;
        REVOKE INSERT, UPDATE, DELETE, TRUNCATE, REFERENCES, TRIGGER, MAINTAIN ON TABLE public.youtube_collection_projection_generations FROM hololive_scraper;
        REVOKE INSERT, SELECT, UPDATE, DELETE, TRUNCATE, REFERENCES, TRIGGER, MAINTAIN ON TABLE public.youtube_collection_runtime_kinds FROM hololive_scraper;
        REVOKE INSERT, SELECT, UPDATE, DELETE, TRUNCATE, REFERENCES, TRIGGER, MAINTAIN ON TABLE public.youtube_collection_target_reasons FROM hololive_scraper;
        REVOKE INSERT, UPDATE, DELETE, TRUNCATE, REFERENCES, TRIGGER, MAINTAIN ON TABLE public.youtube_collection_targets FROM hololive_scraper;
        REVOKE INSERT, SELECT, UPDATE, DELETE, TRUNCATE, REFERENCES, TRIGGER, MAINTAIN ON TABLE public.youtube_content_absence_slots FROM hololive_scraper;
        REVOKE INSERT, SELECT, UPDATE, DELETE, TRUNCATE, REFERENCES, TRIGGER, MAINTAIN ON TABLE public.youtube_content_channel_heads FROM hololive_scraper;
        REVOKE INSERT, SELECT, UPDATE, DELETE, TRUNCATE, REFERENCES, TRIGGER, MAINTAIN ON TABLE public.youtube_content_evidence_clocks FROM hololive_scraper;
        REVOKE INSERT, SELECT, UPDATE, DELETE, TRUNCATE, REFERENCES, TRIGGER, MAINTAIN ON TABLE public.youtube_live_absence_slots FROM hololive_scraper;
        REVOKE INSERT, SELECT, UPDATE, DELETE, TRUNCATE, REFERENCES, TRIGGER, MAINTAIN ON TABLE public.youtube_live_pending_ends FROM hololive_scraper;
        REVOKE INSERT, SELECT, UPDATE, DELETE, TRUNCATE, REFERENCES, TRIGGER, MAINTAIN ON TABLE public.youtube_live_reconciliation_heads FROM hololive_scraper;
        REVOKE INSERT, SELECT, UPDATE, DELETE, TRUNCATE, REFERENCES, TRIGGER, MAINTAIN ON TABLE public.youtube_live_review_receipt_facts FROM hololive_scraper;
        REVOKE INSERT, SELECT, UPDATE, DELETE, TRUNCATE, REFERENCES, TRIGGER, MAINTAIN ON TABLE public.youtube_live_review_receipts FROM hololive_scraper;
        REVOKE INSERT, SELECT, UPDATE, DELETE, TRUNCATE, REFERENCES, TRIGGER, MAINTAIN ON TABLE public.youtube_live_runtime_state FROM hololive_scraper;
        REVOKE INSERT, SELECT, UPDATE, DELETE, TRUNCATE, REFERENCES, TRIGGER, MAINTAIN ON TABLE public.youtube_live_sessions FROM hololive_scraper;
        REVOKE INSERT, SELECT, UPDATE, DELETE, TRUNCATE, REFERENCES, TRIGGER, MAINTAIN ON TABLE public.youtube_live_time_finalizations FROM hololive_scraper;
        REVOKE INSERT, SELECT, UPDATE, DELETE, TRUNCATE, REFERENCES, TRIGGER, MAINTAIN ON TABLE public.youtube_notification_outbox FROM hololive_scraper;
        REVOKE INSERT, SELECT, UPDATE, DELETE, TRUNCATE, REFERENCES, TRIGGER, MAINTAIN ON TABLE public.youtube_schedule_items FROM hololive_scraper;
        REVOKE INSERT, SELECT, UPDATE, DELETE, TRUNCATE, REFERENCES, TRIGGER, MAINTAIN ON TABLE public.youtube_video_availability FROM hololive_scraper;
        GRANT ALL ON FUNCTION public.assert_source_observation_payload_count(actual bigint, expected bigint) TO hololive_scraper;
        GRANT ALL ON FUNCTION public.assert_source_observation_payload_match(requested_id bigint, stored_payload jsonb, expected_payload jsonb) TO hololive_scraper;
        GRANT ALL ON FUNCTION public.lock_current_youtube_collection_projection() TO hololive_scraper;
        GRANT ALL ON FUNCTION public.lock_observation_contract(requested_provider text, requested_observation_kind text) TO hololive_scraper;
        GRANT ALL ON FUNCTION public.lock_source_observation_identity(requested_provider text, requested_observation_kind text, requested_subject_key text, requested_observation_key text, requested_schema_version smallint, requested_contract_generation bigint) TO hololive_scraper;
        GRANT ALL ON FUNCTION public.lock_source_observation_payload(requested_kind text, requested_version smallint, requested_digest bytea, expected_payload jsonb) TO hololive_scraper;
        GRANT ALL ON FUNCTION public.source_observation_provenance_id(requested_job_key text, requested_collector_instance text, requested_collection_job_kind text) TO hololive_scraper;
        GRANT ALL ON FUNCTION public.youtube_collection_job_candidates(p_generation bigint, p_kinds text[], p_provider text, p_job_kind text, p_excluded text[], p_limit integer) TO hololive_scraper;
        GRANT ALL ON FUNCTION public.youtube_collection_job_global_candidates(p_generation bigint, p_kinds text[], p_exact_subject boolean, p_subject_key text, p_job_key text, p_excluded text[]) TO hololive_scraper;
        GRANT ALL ON FUNCTION public.youtube_collection_membership_valid(requested_kinds text[], requested_exact_subject boolean, requested_subject_key text, requested_target_count integer, requested_generation bigint) TO hololive_scraper;
        GRANT SELECT ON TABLE public.observation_contract_generations TO hololive_scraper;
        GRANT SELECT,INSERT,UPDATE ON TABLE public.source_collection_checkpoints TO hololive_scraper;
        GRANT INSERT ON TABLE public.source_observation_collisions TO hololive_scraper;
        GRANT SELECT,USAGE ON SEQUENCE public.source_observation_collisions_id_seq TO hololive_scraper;
        GRANT SELECT,INSERT ON TABLE public.source_observation_payloads TO hololive_scraper;
        GRANT SELECT,USAGE ON SEQUENCE public.source_observation_payloads_id_seq TO hololive_scraper;
        GRANT SELECT ON TABLE public.source_observation_provenances TO hololive_scraper;
        GRANT SELECT,INSERT ON TABLE public.source_observation_queue TO hololive_scraper;
        GRANT SELECT,INSERT ON TABLE public.source_observations TO hololive_scraper;
        GRANT SELECT,USAGE ON SEQUENCE public.source_observations_id_seq TO hololive_scraper;
        GRANT SELECT,INSERT,UPDATE ON TABLE public.youtube_collection_job_leases TO hololive_scraper;
        GRANT SELECT ON TABLE public.youtube_collection_projection_generations TO hololive_scraper;
        GRANT SELECT ON TABLE public.youtube_collection_targets TO hololive_scraper;
    END IF;
    IF EXISTS (SELECT FROM pg_catalog.pg_roles WHERE rolname = 'hololive_alarm_worker') THEN
        GRANT USAGE ON SCHEMA public TO hololive_alarm_worker;
        GRANT SELECT ON TABLE public.alarm_dispatch_closeout_receipts TO hololive_alarm_worker;
        GRANT SELECT,INSERT,DELETE,UPDATE ON TABLE public.alarm_dispatch_deliveries TO hololive_alarm_worker;
        GRANT USAGE ON SEQUENCE public.alarm_dispatch_deliveries_id_seq TO hololive_alarm_worker;
        GRANT SELECT,INSERT,UPDATE ON TABLE public.alarm_dispatch_event_collisions TO hololive_alarm_worker;
        GRANT USAGE ON SEQUENCE public.alarm_dispatch_event_collisions_id_seq TO hololive_alarm_worker;
        GRANT SELECT,INSERT,DELETE,UPDATE ON TABLE public.alarm_dispatch_events TO hololive_alarm_worker;
        GRANT USAGE ON SEQUENCE public.alarm_dispatch_events_id_seq TO hololive_alarm_worker;
        GRANT SELECT,INSERT,DELETE,UPDATE ON TABLE public.alarm_dispatch_send_units TO hololive_alarm_worker;
        GRANT USAGE ON SEQUENCE public.alarm_dispatch_send_units_id_seq TO hololive_alarm_worker;
        GRANT SELECT,INSERT,DELETE,UPDATE ON TABLE public.alarm_room_display_names TO hololive_alarm_worker;
        GRANT SELECT,INSERT,DELETE,UPDATE ON TABLE public.alarm_upcoming_candidates TO hololive_alarm_worker;
        GRANT SELECT,INSERT,DELETE,UPDATE ON TABLE public.alarms TO hololive_alarm_worker;
        GRANT USAGE ON SEQUENCE public.alarms_id_seq TO hololive_alarm_worker;
        GRANT SELECT,INSERT,UPDATE ON TABLE public.kakao_rooms TO hololive_alarm_worker;
        GRANT SELECT ON TABLE public.members TO hololive_alarm_worker;
        GRANT SELECT ON TABLE public.message_strings TO hololive_alarm_worker;
        GRANT SELECT ON TABLE public.notification_templates TO hololive_alarm_worker;
        GRANT SELECT,UPDATE ON TABLE public.x_space_session TO hololive_alarm_worker;
        GRANT SELECT,INSERT,DELETE ON TABLE public.x_space_starts TO hololive_alarm_worker;
        GRANT SELECT,INSERT,UPDATE ON TABLE public.youtube_community_shorts_alarm_states TO hololive_alarm_worker;
        GRANT SELECT,UPDATE ON TABLE public.youtube_content_alarm_tracking TO hololive_alarm_worker;
        GRANT SELECT ON TABLE public.youtube_live_sessions TO hololive_alarm_worker;
        GRANT SELECT,INSERT,UPDATE ON TABLE public.youtube_notification_delivery TO hololive_alarm_worker;
        GRANT USAGE ON SEQUENCE public.youtube_notification_delivery_id_seq TO hololive_alarm_worker;
        GRANT SELECT,INSERT,DELETE,UPDATE ON TABLE public.youtube_notification_delivery_ledger TO hololive_alarm_worker;
        GRANT SELECT,INSERT,DELETE,UPDATE ON TABLE public.youtube_notification_delivery_telemetry TO hololive_alarm_worker;
        GRANT USAGE ON SEQUENCE public.youtube_notification_delivery_telemetry_id_seq TO hololive_alarm_worker;
        GRANT SELECT,DELETE,UPDATE ON TABLE public.youtube_notification_outbox TO hololive_alarm_worker;
        GRANT SELECT,INSERT,DELETE,UPDATE ON TABLE public.youtube_notification_send_request TO hololive_alarm_worker;
        GRANT SELECT ON TABLE public.youtube_schedule_items TO hololive_alarm_worker;
    END IF;
END
$acl$;

DO $acl$
DECLARE
    item record;
BEGIN
    FOR item IN
        SELECT DISTINCT format('%s %s', CASE object.relkind WHEN 'S' THEN 'SEQUENCE' ELSE 'TABLE' END, object.oid::regclass) AS target,
               role.rolname AS grantee
        FROM pg_catalog.pg_class object
        CROSS JOIN LATERAL pg_catalog.aclexplode(object.relacl) privilege
        JOIN pg_catalog.pg_roles role ON role.oid = privilege.grantee
        WHERE object.relnamespace = 'public'::regnamespace AND object.relname LIKE 'event\_grade\_%'
          AND object.relkind IN ('r','S') AND privilege.grantee <> object.relowner
        UNION
        SELECT DISTINCT format('FUNCTION %s', object.oid::regprocedure), role.rolname
        FROM pg_catalog.pg_proc object
        CROSS JOIN LATERAL pg_catalog.aclexplode(object.proacl) privilege
        JOIN pg_catalog.pg_roles role ON role.oid = privilege.grantee
        WHERE object.pronamespace = 'public'::regnamespace AND object.proname LIKE 'event\_grade\_%' AND object.proname <> 'event_grade_claim_cutoffs'
          AND privilege.grantee <> object.proowner
    LOOP
        EXECUTE format('REVOKE ALL ON %s FROM %I', item.target, item.grantee);
    END LOOP;
END
$acl$;
DO $acl$
BEGIN
    IF EXISTS (SELECT FROM pg_catalog.pg_roles WHERE rolname = 'hololive_alarm_worker') THEN
        GRANT SELECT,INSERT,UPDATE ON TABLE public.event_grade_catalogs, public.event_grade_chapters, public.event_grade_requests TO hololive_alarm_worker;
        GRANT SELECT,INSERT,DELETE ON TABLE public.event_grade_borders TO hololive_alarm_worker;
        GRANT USAGE ON SEQUENCE public.event_grade_requests_id_seq TO hololive_alarm_worker;
        GRANT SELECT ON TABLE public.event_grade_observations TO hololive_alarm_worker;
        GRANT SELECT,UPDATE ON TABLE public.event_grade_consumer_offsets TO hololive_alarm_worker;
        GRANT SELECT ON TABLE public.event_grade_regions, public.event_grade_collection_leases TO hololive_alarm_worker;
    END IF;
    IF EXISTS (SELECT FROM pg_catalog.pg_roles WHERE rolname = 'hololive_collector_c') THEN
        GRANT EXECUTE ON FUNCTION public.event_grade_claim_catalog(text,text,integer),
            public.event_grade_claim_cutoffs(text,text,integer,integer),
            public.event_grade_release(text,text,bigint),
            public.event_grade_publish(text,text,bigint,timestamptz,timestamptz,jsonb) TO hololive_collector_c;
    END IF;
END
$acl$;

REVOKE ALL ON TABLE public.kakao_room_delivery_pauses FROM PUBLIC;
DO $acl$
DECLARE
    item record;
BEGIN
    FOR item IN
        SELECT DISTINCT r.rolname
        FROM pg_catalog.pg_class c
        CROSS JOIN LATERAL pg_catalog.aclexplode(c.relacl) a
        JOIN pg_catalog.pg_roles r ON r.oid = a.grantee
        WHERE c.oid = 'public.kakao_room_delivery_pauses'::regclass AND a.grantee <> c.relowner
    LOOP
        EXECUTE format('REVOKE ALL ON TABLE public.kakao_room_delivery_pauses FROM %I', item.rolname);
    END LOOP;
    IF EXISTS (SELECT FROM pg_catalog.pg_roles WHERE rolname = 'hololive_alarm_worker') THEN
        GRANT SELECT, INSERT ON TABLE public.kakao_room_delivery_pauses TO hololive_alarm_worker;
    END IF;
    IF EXISTS (SELECT FROM pg_catalog.pg_roles WHERE rolname = 'hololive_runtime') THEN
        GRANT SELECT, DELETE ON TABLE public.kakao_room_delivery_pauses TO hololive_runtime;
    END IF;
END
$acl$;

REVOKE ALL ON TABLE public.schedule_poster_notices FROM PUBLIC;
DO $acl$
DECLARE
    item record;
BEGIN
    FOR item IN
        SELECT DISTINCT r.rolname
        FROM pg_catalog.pg_class c
        CROSS JOIN LATERAL pg_catalog.aclexplode(c.relacl) a
        JOIN pg_catalog.pg_roles r ON r.oid = a.grantee
        WHERE c.oid = 'public.schedule_poster_notices'::regclass AND a.grantee <> c.relowner
    LOOP
        EXECUTE format('REVOKE ALL ON TABLE public.schedule_poster_notices FROM %I', item.rolname);
    END LOOP;
    IF EXISTS (SELECT FROM pg_catalog.pg_roles WHERE rolname = 'hololive_runtime') THEN
        GRANT SELECT, INSERT, UPDATE ON TABLE public.schedule_poster_notices TO hololive_runtime;
    END IF;
END
$acl$;

REVOKE ALL ON TABLE public.youtube_live_session_application_heads FROM PUBLIC;
DO $acl$
DECLARE
    item record;
BEGIN
    FOR item IN
        SELECT DISTINCT r.rolname
        FROM pg_catalog.pg_class c
        CROSS JOIN LATERAL pg_catalog.aclexplode(c.relacl) a
        JOIN pg_catalog.pg_roles r ON r.oid = a.grantee
        WHERE c.oid = 'public.youtube_live_session_application_heads'::regclass AND a.grantee <> c.relowner
    LOOP
        EXECUTE format('REVOKE ALL ON TABLE public.youtube_live_session_application_heads FROM %I', item.rolname);
    END LOOP;
    IF EXISTS (SELECT FROM pg_catalog.pg_roles WHERE rolname = 'hololive_runtime') THEN
        GRANT SELECT, INSERT, UPDATE ON TABLE public.youtube_live_session_application_heads TO hololive_runtime;
    END IF;
END
$acl$;

DO $acl$
DECLARE
    dictionary regclass;
    item record;
BEGIN
    FOREACH dictionary IN ARRAY ARRAY[
        'public.source_observation_providers'::regclass, 'public.source_observation_kinds'::regclass,
        'public.source_observation_completeness_values'::regclass, 'public.source_observation_continuity_values'::regclass]
    LOOP
        EXECUTE format('REVOKE ALL ON TABLE %s FROM PUBLIC', dictionary);
        FOR item IN
            SELECT DISTINCT r.rolname
            FROM pg_catalog.pg_class c
            CROSS JOIN LATERAL pg_catalog.aclexplode(c.relacl) a
            JOIN pg_catalog.pg_roles r ON r.oid = a.grantee
            WHERE c.oid = dictionary AND a.grantee <> c.relowner
        LOOP
            EXECUTE format('REVOKE ALL ON TABLE %s FROM %I', dictionary, item.rolname);
        END LOOP;
        IF EXISTS (SELECT FROM pg_catalog.pg_roles WHERE rolname = 'hololive_runtime') THEN
            EXECUTE format('GRANT SELECT ON TABLE %s TO hololive_runtime', dictionary);
        END IF;
        IF EXISTS (SELECT FROM pg_catalog.pg_roles WHERE rolname = 'hololive_scraper') THEN
            EXECUTE format('GRANT SELECT ON TABLE %s TO hololive_scraper', dictionary);
        END IF;
    END LOOP;
END
$acl$;

REVOKE ALL ON TABLE public.source_observation_repeat_heads FROM PUBLIC;
REVOKE ALL ON TABLE public.source_observation_repeats FROM PUBLIC;
REVOKE ALL ON TABLE public.source_observation_repeat_retention_state FROM PUBLIC;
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

DO $settings$
BEGIN
    EXECUTE format('ALTER DATABASE %I SET idle_in_transaction_session_timeout = %L', current_database(), '5min');
    EXECUTE format('ALTER DATABASE %I SET default_toast_compression = %L', current_database(), 'lz4');
END
$settings$;

DO $roles$
DECLARE
    recording_role text;
BEGIN
    FOR recording_role IN
        SELECT DISTINCT role.rolname
        FROM pg_catalog.pg_proc procedure
        CROSS JOIN LATERAL pg_catalog.aclexplode(COALESCE(procedure.proacl,pg_catalog.acldefault('f',procedure.proowner))) privilege
        JOIN pg_catalog.pg_roles role ON role.oid=privilege.grantee
        WHERE procedure.oid='public.record_youtube_live_review(uuid,text,text,text,text)'::regprocedure
          AND privilege.privilege_type='EXECUTE'
    LOOP
        EXECUTE format('GRANT EXECUTE ON FUNCTION public.lock_youtube_live_runtime_state(), public.refresh_youtube_live_runtime_state(text[]) TO %I',recording_role);
    END LOOP;
END
$roles$;

COMMIT;
