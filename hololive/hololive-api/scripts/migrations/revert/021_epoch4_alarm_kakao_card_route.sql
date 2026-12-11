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
    WHERE filename ~ '^[0-9]{3}_epoch4_' AND filename > '021_epoch4_alarm_kakao_card_route.sql';
    IF later IS NOT NULL THEN
        RAISE EXCEPTION 'revert % first', later;
    END IF;
    IF EXISTS (SELECT FROM public.alarm_dispatch_send_units WHERE request_route = 'kakaocard') THEN
        RAISE EXCEPTION 'alarm send units still carry the kakaocard route';
    END IF;
    DELETE FROM public.schema_migration_checksums WHERE filename = '021_epoch4_alarm_kakao_card_route.sql';
    DELETE FROM public.schema_migrations WHERE filename = '021_epoch4_alarm_kakao_card_route.sql';
END
$ledger$;

ALTER TABLE public.alarm_dispatch_send_units DROP CONSTRAINT chk_alarm_send_request_shape;

ALTER TABLE public.alarm_dispatch_send_units
    ADD CONSTRAINT chk_alarm_send_request_shape CHECK (
        request_generation >= 0 AND request_generation <= 2
        AND (
            (request_body IS NULL AND request_route IS NULL AND request_body_hash IS NULL
             AND request_delivery_ids IS NULL AND base_client_request_id IS NULL AND request_generation = 0)
            OR (request_body IS NOT NULL AND request_route IS NOT NULL
                AND request_route = ANY (ARRAY['text'::text, 'richtext'::text])
                AND request_body_hash IS NOT NULL AND request_body_hash ~ '^[0-9a-f]{64}$'::text
                AND request_delivery_ids IS NOT NULL
                AND cardinality(request_delivery_ids) >= 1 AND cardinality(request_delivery_ids) <= 10
                AND base_client_request_id IS NOT NULL
                AND base_client_request_id ~ '^[A-Za-z0-9._:-]{8,160}$'::text)
        )
    );

COMMIT;
