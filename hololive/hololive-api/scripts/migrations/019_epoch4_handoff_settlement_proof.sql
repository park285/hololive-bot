BEGIN;
SET LOCAL lock_timeout = '3s';

ALTER TABLE public.youtube_notification_send_request
    ADD COLUMN handoff_settled_action text,
    ADD COLUMN handoff_settled_claim_xid text;

ALTER TABLE public.youtube_notification_send_request
    ADD CONSTRAINT chk_youtube_send_request_handoff_settled CHECK (
        (handoff_settled_action IS NULL) = (handoff_settled_claim_xid IS NULL)
        AND (
            handoff_settled_action IS NULL
            OR (
                handoff_settled_action = ANY (ARRAY[
                    'complete'::text,
                    'reissue'::text,
                    'exhaust'::text,
                    'quarantine'::text,
                    'pause_room'::text,
                    'closed'::text
                ])
                AND handoff_settled_claim_xid <> ''
                AND handoff_next_check_at IS NULL
            )
        )
    );

COMMIT;
