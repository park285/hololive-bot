BEGIN;
SET LOCAL lock_timeout = '3s';

DO $ledger$
DECLARE
    later text;
BEGIN
    IF pg_catalog.to_regclass('public.schema_migrations') IS NULL THEN
        RETURN;
    END IF;
    SELECT pg_catalog.max(filename) INTO later
    FROM public.schema_migrations
    WHERE filename ~ '^[0-9]{3}_epoch4_' AND filename > '023_epoch4_event_grade_observation_retention.sql';
    IF later IS NOT NULL THEN
        RAISE EXCEPTION 'revert % first', later;
    END IF;
    DELETE FROM public.schema_migration_checksums WHERE filename = '023_epoch4_event_grade_observation_retention.sql';
    DELETE FROM public.schema_migrations WHERE filename = '023_epoch4_event_grade_observation_retention.sql';
END
$ledger$;

CREATE OR REPLACE FUNCTION public.event_grade_publish(p_job_key text, p_owner text, p_epoch bigint, p_started_at timestamptz, p_observed_at timestamptz, p_payload jsonb)
    RETURNS bigint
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
    UPDATE public.event_grade_collection_leases l
    SET owner_instance = NULL, claimed_at = NULL, lease_expires_at = NULL, catalog_interrupted = false, last_completed_at = now_at
    WHERE l.job_key = lease.job_key;
    RETURN next_seq;
END
$$;

COMMIT;
