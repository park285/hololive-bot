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
    WHERE filename ~ '^[0-9]{3}_epoch4_' AND filename > '020_epoch4_drop_notification_template_go_backup.sql';
    IF later IS NOT NULL THEN
        RAISE EXCEPTION 'revert % first', later;
    END IF;
    DELETE FROM public.schema_migration_checksums WHERE filename = '020_epoch4_drop_notification_template_go_backup.sql';
    DELETE FROM public.schema_migrations WHERE filename = '020_epoch4_drop_notification_template_go_backup.sql';
END
$ledger$;

CREATE TABLE public.notification_templates_go_backup (
    id bigint PRIMARY KEY,
    template_key character varying(50) NOT NULL,
    channel_id character varying(64),
    format_variant text NOT NULL,
    body text NOT NULL,
    row_version bigint NOT NULL,
    updated_at timestamp with time zone NOT NULL
);

REVOKE ALL ON TABLE public.notification_templates_go_backup FROM PUBLIC;

DO $acl$
DECLARE
    item record;
BEGIN
    FOR item IN
        SELECT DISTINCT r.rolname
        FROM pg_catalog.pg_class c
        CROSS JOIN LATERAL pg_catalog.aclexplode(c.relacl) a
        JOIN pg_catalog.pg_roles r ON r.oid = a.grantee
        WHERE c.oid = 'public.notification_templates_go_backup'::regclass
          AND a.grantee <> c.relowner
    LOOP
        EXECUTE format('REVOKE ALL ON TABLE public.notification_templates_go_backup FROM %I', item.rolname);
    END LOOP;
END
$acl$;

COMMIT;
