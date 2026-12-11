BEGIN;
SET LOCAL lock_timeout = '3s';

ALTER TABLE public.alarm_dispatch_send_units DROP CONSTRAINT chk_alarm_send_request_shape;

ALTER TABLE public.alarm_dispatch_send_units
    ADD CONSTRAINT chk_alarm_send_request_shape CHECK (
        request_generation >= 0 AND request_generation <= 2
        AND (
            (request_body IS NULL AND request_route IS NULL AND request_body_hash IS NULL
             AND request_delivery_ids IS NULL AND base_client_request_id IS NULL AND request_generation = 0)
            OR (request_body IS NOT NULL AND request_route IS NOT NULL
                AND request_route = ANY (ARRAY['text'::text, 'richtext'::text, 'kakaocard'::text])
                AND request_body_hash IS NOT NULL AND request_body_hash ~ '^[0-9a-f]{64}$'::text
                AND request_delivery_ids IS NOT NULL
                AND cardinality(request_delivery_ids) >= 1 AND cardinality(request_delivery_ids) <= 10
                AND base_client_request_id IS NOT NULL
                AND base_client_request_id ~ '^[A-Za-z0-9._:-]{8,160}$'::text)
        )
    );

COMMIT;
