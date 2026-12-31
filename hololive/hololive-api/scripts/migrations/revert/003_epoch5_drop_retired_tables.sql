BEGIN;
SET LOCAL lock_timeout = '3s';
DO $ledger$
DECLARE
    later text;
BEGIN
    IF pg_catalog.to_regclass('public.schema_migrations') IS NULL THEN
        RETURN;
    END IF;
    SELECT pg_catalog.max(filename) INTO later FROM public.schema_migrations
    WHERE filename ~ '^[0-9]{3}_epoch5_' AND filename > '003_epoch5_drop_retired_tables.sql';
    IF later IS NOT NULL THEN
        RAISE EXCEPTION 'revert % first', later;
    END IF;
    DELETE FROM public.schema_migration_checksums WHERE filename = '003_epoch5_drop_retired_tables.sql';
    DELETE FROM public.schema_migrations WHERE filename = '003_epoch5_drop_retired_tables.sql';
END
$ledger$;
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
CREATE TABLE public.member_schedule_card_templates (
    member_id integer NOT NULL,
    template text NOT NULL,
    CONSTRAINT member_schedule_card_templates_template_check CHECK ((template = ANY (ARRAY['classic'::text, 'orbit'::text])))
);
CREATE TABLE public.message_strings (
    id bigint NOT NULL,
    namespace character varying(32) NOT NULL,
    key character varying(64) NOT NULL,
    value text NOT NULL,
    created_at timestamp with time zone DEFAULT now() NOT NULL,
    updated_at timestamp with time zone DEFAULT now() NOT NULL
);
CREATE SEQUENCE public.message_strings_id_seq START WITH 1 INCREMENT BY 1 NO MINVALUE NO MAXVALUE CACHE 1;
ALTER SEQUENCE public.message_strings_id_seq OWNED BY public.message_strings.id;
ALTER TABLE ONLY public.message_strings ALTER COLUMN id SET DEFAULT nextval('public.message_strings_id_seq'::regclass);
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
CREATE SEQUENCE public.notification_templates_id_seq START WITH 1 INCREMENT BY 1 NO MINVALUE NO MAXVALUE CACHE 1;
ALTER SEQUENCE public.notification_templates_id_seq OWNED BY public.notification_templates.id;
ALTER TABLE ONLY public.notification_templates ALTER COLUMN id SET DEFAULT nextval('public.notification_templates_id_seq'::regclass);
CREATE TABLE public.notification_template_revisions (
    id bigint NOT NULL,
    template_id bigint NOT NULL,
    body text NOT NULL,
    created_at timestamp with time zone DEFAULT now() NOT NULL
);
CREATE SEQUENCE public.notification_template_revisions_id_seq START WITH 1 INCREMENT BY 1 NO MINVALUE NO MAXVALUE CACHE 1;
ALTER SEQUENCE public.notification_template_revisions_id_seq OWNED BY public.notification_template_revisions.id;
ALTER TABLE ONLY public.notification_template_revisions ALTER COLUMN id SET DEFAULT nextval('public.notification_template_revisions_id_seq'::regclass);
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
CREATE TABLE public.youtube_channel_profiles (
    channel_id character varying(64) NOT NULL,
    avatar jsonb,
    banner jsonb,
    updated_at timestamp with time zone DEFAULT now() NOT NULL
);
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
CREATE SEQUENCE public.youtube_notification_delivery_telemetry_id_seq START WITH 1 INCREMENT BY 1 NO MINVALUE NO MAXVALUE CACHE 1;
ALTER SEQUENCE public.youtube_notification_delivery_telemetry_id_seq OWNED BY public.youtube_notification_delivery_telemetry.id;
ALTER TABLE ONLY public.youtube_notification_delivery_telemetry ALTER COLUMN id SET DEFAULT nextval('public.youtube_notification_delivery_telemetry_id_seq'::regclass);
ALTER TABLE ONLY public.member_schedule_card_templates ADD CONSTRAINT member_schedule_card_templates_pkey PRIMARY KEY (member_id);
ALTER TABLE ONLY public.member_schedule_card_templates ADD CONSTRAINT member_schedule_card_templates_member_id_fkey FOREIGN KEY (member_id) REFERENCES public.members(id) ON DELETE CASCADE;
ALTER TABLE ONLY public.message_strings ADD CONSTRAINT message_strings_pkey PRIMARY KEY (id);
ALTER TABLE ONLY public.message_strings ADD CONSTRAINT ux_message_strings UNIQUE (namespace, key);
ALTER TABLE ONLY public.notification_templates ADD CONSTRAINT notification_templates_pkey PRIMARY KEY (id);
ALTER TABLE ONLY public.notification_template_revisions ADD CONSTRAINT notification_template_revisions_pkey PRIMARY KEY (id);
ALTER TABLE ONLY public.notification_template_revisions ADD CONSTRAINT notification_template_revisions_template_id_fkey FOREIGN KEY (template_id) REFERENCES public.notification_templates(id) ON DELETE CASCADE;
ALTER TABLE ONLY public.source_observation_consumer_offsets ADD CONSTRAINT source_observation_consumer_offsets_pkey PRIMARY KEY (consumer_name, observation_kind);
ALTER TABLE ONLY public.youtube_channel_profiles ADD CONSTRAINT youtube_channel_profiles_pkey PRIMARY KEY (channel_id);
ALTER TABLE ONLY public.youtube_community_shorts_source_posts ADD CONSTRAINT youtube_community_shorts_source_posts_pkey PRIMARY KEY (kind, post_id);
ALTER TABLE ONLY public.youtube_notification_delivery_telemetry ADD CONSTRAINT youtube_notification_delivery_telemetry_pkey PRIMARY KEY (id);
CREATE INDEX idx_template_revisions_template_created ON public.notification_template_revisions USING btree (template_id, created_at DESC);
CREATE UNIQUE INDEX idx_ydt_delivery_attempt ON public.youtube_notification_delivery_telemetry USING btree (delivery_id, attempt_ordinal);
CREATE INDEX idx_ydt_logged_event_retention ON public.youtube_notification_delivery_telemetry USING btree (event_at, id) WHERE (logged_at IS NOT NULL);
CREATE INDEX idx_ydt_outbox ON public.youtube_notification_delivery_telemetry USING btree (outbox_id);
CREATE INDEX idx_ydt_pending_next ON public.youtube_notification_delivery_telemetry USING btree (next_attempt_at, event_at) WHERE (logged_at IS NULL);
CREATE UNIQUE INDEX ux_notification_templates_channel_format ON public.notification_templates USING btree (template_key, channel_id, format_variant) WHERE (channel_id IS NOT NULL);
CREATE UNIQUE INDEX ux_notification_templates_default_format ON public.notification_templates USING btree (template_key, format_variant) WHERE (channel_id IS NULL);
CREATE TRIGGER notification_template_row_version_trigger BEFORE UPDATE ON public.notification_templates FOR EACH ROW EXECUTE FUNCTION public.notification_template_row_version();
DO $acl$
BEGIN
    IF EXISTS (SELECT FROM pg_catalog.pg_roles WHERE rolname = 'hololive_runtime') THEN
        REVOKE DELETE, TRUNCATE, REFERENCES, TRIGGER, MAINTAIN ON TABLE public.source_observation_consumer_offsets FROM hololive_runtime;
        GRANT SELECT, INSERT, UPDATE ON TABLE public.source_observation_consumer_offsets TO hololive_runtime;
        GRANT SELECT, INSERT, UPDATE ON TABLE public.youtube_channel_profiles TO hololive_runtime;
    END IF;
    IF EXISTS (SELECT FROM pg_catalog.pg_roles WHERE rolname = 'hololive_scraper') THEN
        REVOKE ALL ON TABLE public.source_observation_consumer_offsets FROM hololive_scraper;
    END IF;
    IF EXISTS (SELECT FROM pg_catalog.pg_roles WHERE rolname = 'hololive_alarm_worker') THEN
        GRANT SELECT ON TABLE public.message_strings TO hololive_alarm_worker;
        GRANT SELECT ON TABLE public.notification_templates TO hololive_alarm_worker;
        GRANT SELECT, INSERT, DELETE, UPDATE ON TABLE public.youtube_notification_delivery_telemetry TO hololive_alarm_worker;
        GRANT USAGE ON SEQUENCE public.youtube_notification_delivery_telemetry_id_seq TO hololive_alarm_worker;
    END IF;
END
$acl$;
COMMIT;
