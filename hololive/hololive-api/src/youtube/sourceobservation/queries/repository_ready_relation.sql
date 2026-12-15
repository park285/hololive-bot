replay_epoch AS MATERIALIZED (
    SELECT cutoff_received_at
    FROM source_observation_replay_epoch
    WHERE singleton
    LIMIT 1
), active_backlog AS MATERIALIZED (
    SELECT queue.observation_id,
           queue.available_at,
           CASE WHEN queue.status = 'PROCESSING' THEN queue.lease_expires_at ELSE queue.available_at END AS eligible_at,
           queue.attempt_count,
           observation.observation_kind_id,
           observation.observation_kind_id = ANY(ARRAY(
               SELECT id FROM source_observation_kinds WHERE name IN ('shorts_list', 'video_list')
           )) AS is_list,
           observation.subject_key,
           observation.scheduled_for,
           (queue.status = 'PENDING' AND queue.available_at <= NOW())
           OR
           (queue.status = 'PROCESSING' AND queue.lease_expires_at <= NOW()) AS due
    FROM source_observation_queue AS queue
    JOIN source_observations AS observation ON observation.id = queue.observation_id
    WHERE (queue.status = 'PENDING' OR queue.status = 'PROCESSING')
      AND observation.observation_kind_id = ANY(ARRAY(
          SELECT kind.id FROM source_observation_kinds AS kind WHERE kind.name = ANY($1::text[])
      ))
      AND NOT EXISTS (
          SELECT 1
          FROM replay_epoch AS epoch
          WHERE observation.received_at < epoch.cutoff_received_at
      )
), head_candidates AS MATERIALIZED (
    SELECT observation_id, available_at, eligible_at, observation_kind_id, subject_key, is_list,
           due AND attempt_count < {{max_attempts}} AS claimable
    FROM active_backlog
    WHERE NOT is_list OR (observation_kind_id, subject_key, scheduled_for) IN (
        SELECT observation_kind_id, subject_key, MIN(scheduled_for)
        FROM active_backlog
        WHERE is_list
        GROUP BY observation_kind_id, subject_key
    )
), claim_order AS (
    SELECT observation_id, available_at, eligible_at
    FROM head_candidates
    WHERE claimable AND (
        NOT is_list OR observation_id IN (
            SELECT MIN(observation_id)
            FROM head_candidates
            WHERE is_list
            GROUP BY observation_kind_id, subject_key
        )
    )
)
