BEGIN;
SET LOCAL lock_timeout = '3s';

ALTER TABLE public.youtube_notification_send_request
    DROP CONSTRAINT IF EXISTS chk_youtube_send_request_handoff_settled,
    DROP COLUMN IF EXISTS handoff_settled_action,
    DROP COLUMN IF EXISTS handoff_settled_claim_xid;

COMMIT;
