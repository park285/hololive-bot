BEGIN;
SET LOCAL lock_timeout = '3s';

DROP TABLE public.notification_templates_go_backup;

COMMIT;
