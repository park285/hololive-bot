WITH observation AS MATERIALIZED (
    SELECT observation.id,
           observation.provider_id,
           observation.observation_kind_id,
           observation.subject_key,
           observation.scope_sha256,
           observation.payload_id,
           observation.schedule_observed_at,
           observation.completeness_id,
           observation.continuity_id,
           observation.source_event_at,
           observation.contract_generation,
           (
               SELECT sha256(convert_to(coalesce(string_agg(
                          format('%L %L %L', input.entity_kind, input.entity_key, input.decision), E'\n'
                          ORDER BY input.entity_kind, input.entity_key, input.decision
                      ), ''), 'UTF8'))
               FROM unnest($2::text[], $3::text[], $4::text[]) AS input(entity_kind, entity_key, decision)
           ) AS decision_sha256
    FROM source_observations AS observation
    WHERE observation.id = $1
), head_change AS (
    INSERT INTO source_observation_repeat_heads AS current_head (
        provider_id,
        observation_kind_id,
        subject_key,
        scope_sha256,
        observation_id,
        payload_id,
        schedule_observed_at,
        completeness_id,
        continuity_id,
        source_event_at,
        contract_generation,
        decision_sha256
    )
    SELECT observation.provider_id,
           observation.observation_kind_id,
           observation.subject_key,
           observation.scope_sha256,
           observation.id,
           observation.payload_id,
           observation.schedule_observed_at,
           observation.completeness_id,
           observation.continuity_id,
           observation.source_event_at,
           observation.contract_generation,
           observation.decision_sha256
    FROM observation
    ON CONFLICT (provider_id, observation_kind_id, subject_key, scope_sha256) DO UPDATE
    SET observation_id = EXCLUDED.observation_id,
        payload_id = EXCLUDED.payload_id,
        schedule_observed_at = EXCLUDED.schedule_observed_at,
        completeness_id = EXCLUDED.completeness_id,
        continuity_id = EXCLUDED.continuity_id,
        source_event_at = EXCLUDED.source_event_at,
        contract_generation = EXCLUDED.contract_generation,
        decision_sha256 = EXCLUDED.decision_sha256
    WHERE current_head.observation_id < EXCLUDED.observation_id
    RETURNING OLD.observation_id IS NOT NULL
        AND OLD.payload_id = NEW.payload_id
        AND OLD.schedule_observed_at IS NOT DISTINCT FROM NEW.schedule_observed_at
        AND OLD.completeness_id = NEW.completeness_id
        AND OLD.continuity_id = NEW.continuity_id
        AND OLD.source_event_at IS NOT DISTINCT FROM NEW.source_event_at
        AND OLD.contract_generation = NEW.contract_generation
        AND OLD.decision_sha256 = NEW.decision_sha256 AS repeated
), repeat_marker AS (
    INSERT INTO source_observation_repeats (observation_id)
    SELECT observation.id
    FROM head_change
    CROSS JOIN observation
    JOIN source_observation_kinds AS kind ON kind.id = observation.observation_kind_id
    WHERE head_change.repeated
      AND kind.name IN ('community_page', 'video_list', 'shorts_list', 'live_snapshot', 'channel_live_check', 'video_live_check')
), application AS MATERIALIZED (
    SELECT source_observation_entity_kind_id(input.entity_kind) AS entity_kind_id,
           input.entity_kind,
           input.entity_key,
           source_observation_decision_id(input.decision) AS decision_id,
           input.ordinal
    FROM unnest($2::text[], $3::text[], $4::text[]) WITH ORDINALITY
        AS input(entity_kind, entity_key, decision, ordinal)
), live_session_head AS (
    INSERT INTO youtube_live_session_application_heads (video_id, observation_id)
    SELECT DISTINCT application.entity_key, $1::bigint
    FROM application
    WHERE application.entity_kind = 'youtube_live_session'
    ORDER BY application.entity_key
    ON CONFLICT (video_id) DO UPDATE
    SET observation_id = EXCLUDED.observation_id
    WHERE youtube_live_session_application_heads.observation_id < EXCLUDED.observation_id
)
INSERT INTO source_observation_applications (
    observation_id,
    entity_kind_id,
    entity_key,
    decision_id
)
SELECT $1, application.entity_kind_id, application.entity_key, application.decision_id
FROM application
WHERE application.entity_kind = 'community_window'
   OR NOT EXISTS (SELECT 1 FROM head_change WHERE head_change.repeated)
ORDER BY application.ordinal
ON CONFLICT (observation_id, entity_kind_id, entity_key) DO NOTHING
