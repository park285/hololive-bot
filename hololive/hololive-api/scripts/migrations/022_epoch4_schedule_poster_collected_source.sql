BEGIN;
SET LOCAL lock_timeout = '3s';

ALTER TABLE public.schedule_posters DROP CONSTRAINT chk_schedule_posters_source;

ALTER TABLE public.schedule_posters ADD CONSTRAINT chk_schedule_posters_source CHECK (
    (source = 'x' AND x_user_id <> '' AND post_url ~ '^https://x\.com/i/status/[1-9][0-9]*$'
        AND image_url LIKE 'https://pbs.twimg.com/%' AND image_sha256 IS NULL)
    OR (source = 'youtube_community' AND x_user_id = '' AND post_url ~ '^https://www\.youtube\.com/post/[A-Za-z0-9_-]+$'
        AND image_url LIKE 'https://yt3.ggpht.com/%' AND image_sha256 IS NULL)
    OR (source = 'youtube_thumbnail' AND x_user_id = '' AND post_url ~ '^https://www\.youtube\.com/watch\?v=[A-Za-z0-9_-]{11}$'
        AND image_url = 'https://i.ytimg.com/vi/' || substr(post_url, 33) || '/maxresdefault.jpg'
        AND image_sha256 IS NOT NULL AND image_sha256 ~ '^[0-9a-f]{64}$')
    OR (source = 'manual' AND x_user_id = '' AND post_url ~ '^[^\x01-\x20\x7F]([^\x01-\x1F\x7F]*[^\x01-\x20\x7F])?$' AND char_length(post_url) <= 2048
        AND image_url = '' AND image_sha256 IS NOT NULL AND image_sha256 ~ '^[0-9a-f]{64}$')
    OR (source = 'collected' AND x_user_id = '' AND post_url ~ '^[^\x01-\x20\x7F]([^\x01-\x1F\x7F]*[^\x01-\x20\x7F])?$' AND char_length(post_url) <= 2048
        AND image_url = '' AND image_sha256 IS NULL AND image_data IS NULL)
);

COMMIT;
