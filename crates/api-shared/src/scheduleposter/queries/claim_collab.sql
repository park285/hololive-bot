WITH active AS MATERIALIZED (
    SELECT DISTINCT video_id
    FROM youtube_schedule_items
    WHERE provider IN ('holodex', 'hololive_official') AND video_id <> ''
      AND scheduled_at >= $1::timestamptz - interval '24 hours'
      AND scheduled_at < $1::timestamptz + interval '8 days'
      AND cardinality(collabo_talent_names) > 0
), pending AS MATERIALIZED (
    SELECT i.video_id, i.input_hash, i.host, i.official_title, i.title, i.description, i.official, i.mentions
    FROM active a
    CROSS JOIN LATERAL (
        SELECT video_id, input_hash, host, official_title, title, description, official, mentions, scheduled_at
        FROM youtube_collab_inputs WHERE video_id = a.video_id OFFSET 0
    ) i
    LEFT JOIN youtube_collab_decisions d ON d.video_id = i.video_id
    WHERE i.description <> '' AND i.input_hash IS DISTINCT FROM d.input_hash
    ORDER BY i.scheduled_at, i.video_id LIMIT 1
), claimed AS (
    INSERT INTO youtube_collab_decisions AS d (video_id, input_hash, model, outcome)
    SELECT video_id, input_hash, $2, 'requested' FROM pending
    ON CONFLICT (video_id) DO UPDATE
    SET input_hash = excluded.input_hash, model = excluded.model, outcome = 'requested',
        updated_at = now(), participating = '{}', absent = '{}', uncertain = '{}'
    WHERE d.input_hash <> excluded.input_hash
    RETURNING video_id, updated_at
)
SELECT p.video_id, p.input_hash, c.updated_at, p.host, p.official_title, p.title, p.description, p.official, p.mentions
FROM pending p JOIN claimed c USING (video_id)
