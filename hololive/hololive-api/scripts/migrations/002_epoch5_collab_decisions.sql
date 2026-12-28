BEGIN;
SET LOCAL lock_timeout = '3s';

ALTER TABLE public.schedule_poster_posts ADD COLUMN collab_withdrawn boolean NOT NULL DEFAULT false;
ALTER TABLE public.youtube_schedule_items ADD COLUMN description text NOT NULL DEFAULT ''
    CONSTRAINT chk_schedule_description CHECK (char_length(description) <= 5000);
CREATE INDEX youtube_schedule_collab_video ON public.youtube_schedule_items (video_id);

CREATE TABLE public.youtube_collab_decisions (
    video_id text PRIMARY KEY CHECK (length(video_id) BETWEEN 1 AND 128),
    input_hash bytea NOT NULL CHECK (octet_length(input_hash) = 32),
    model text NOT NULL CHECK (length(model) BETWEEN 1 AND 64),
    outcome text NOT NULL CHECK (outcome IN ('requested', 'decided', 'blocked', 'failed')),
    participating text[] NOT NULL DEFAULT '{}',
    absent text[] NOT NULL DEFAULT '{}',
    uncertain text[] NOT NULL DEFAULT '{}',
    updated_at timestamptz NOT NULL DEFAULT now(),
    CONSTRAINT chk_collab_result CHECK (
        (outcome = 'decided') = (cardinality(participating || absent || uncertain) > 0)
        AND NOT participating && absent AND NOT participating && uncertain AND NOT absent && uncertain
    )
);

CREATE VIEW public.youtube_collab_inputs AS
WITH latest AS (
    SELECT DISTINCT ON (video_id, provider) video_id, provider, channel_id, title, description, collabo_talent_names, scheduled_at
    FROM public.youtube_schedule_items
    WHERE video_id <> '' AND provider IN ('holodex', 'hololive_official')
    ORDER BY video_id, provider, updated_at DESC, group_key, external_id
), combined AS (
    SELECT video_id,
           coalesce(max(channel_id) FILTER (WHERE provider = 'holodex'), '') AS host,
           coalesce(max(title) FILTER (WHERE provider = 'hololive_official'), '') AS official_title,
           coalesce(max(title) FILTER (WHERE provider = 'holodex'), '') AS title,
           coalesce(max(description) FILTER (WHERE provider = 'holodex'), '') AS description,
           coalesce(max(collabo_talent_names) FILTER (WHERE provider = 'hololive_official'), '{}') AS official,
           coalesce(max(collabo_talent_names) FILTER (WHERE provider = 'holodex'), '{}') AS mentions,
           coalesce(max(scheduled_at) FILTER (WHERE provider = 'holodex'), max(scheduled_at)) AS scheduled_at
    FROM latest GROUP BY video_id
)
SELECT video_id, host, official_title, title, description, official, mentions, scheduled_at,
       sha256(convert_to(jsonb_build_array(video_id, host, official_title, title, description, official, mentions)::text, 'UTF8')) AS input_hash
FROM combined WHERE cardinality(official) + cardinality(mentions) > 0;

CREATE VIEW public.youtube_confirmed_collabs AS
SELECT d.video_id, d.participating
FROM public.youtube_collab_decisions d
JOIN LATERAL (
    SELECT input_hash FROM public.youtube_collab_inputs WHERE video_id = d.video_id OFFSET 0
) i ON i.input_hash = d.input_hash
WHERE d.outcome = 'decided' AND cardinality(d.participating) > 0;

REVOKE ALL ON public.youtube_collab_decisions, public.youtube_collab_inputs, public.youtube_confirmed_collabs FROM PUBLIC;
DO $acl$
DECLARE
    item record;
BEGIN
    FOR item IN
        SELECT DISTINCT c.relname, r.rolname
        FROM pg_catalog.pg_class c
        CROSS JOIN LATERAL pg_catalog.aclexplode(c.relacl) a
        JOIN pg_catalog.pg_roles r ON r.oid = a.grantee
        WHERE c.oid IN ('public.youtube_collab_decisions'::regclass, 'public.youtube_collab_inputs'::regclass,
                        'public.youtube_confirmed_collabs'::regclass) AND a.grantee <> c.relowner
    LOOP
        EXECUTE format('REVOKE ALL ON TABLE public.%I FROM %I', item.relname, item.rolname);
    END LOOP;
    IF EXISTS (SELECT FROM pg_catalog.pg_roles WHERE rolname = 'hololive_runtime') THEN
        GRANT SELECT, INSERT, UPDATE ON public.youtube_collab_decisions TO hololive_runtime;
        GRANT SELECT ON public.youtube_collab_inputs, public.youtube_confirmed_collabs TO hololive_runtime;
    END IF;
    IF EXISTS (SELECT FROM pg_catalog.pg_roles WHERE rolname = 'hololive_alarm_worker') THEN
        GRANT SELECT ON public.youtube_confirmed_collabs TO hololive_alarm_worker;
    END IF;
END
$acl$;
COMMIT;
