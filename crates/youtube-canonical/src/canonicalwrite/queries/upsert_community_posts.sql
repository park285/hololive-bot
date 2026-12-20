INSERT INTO youtube_community_posts AS p
	(post_id, channel_id, author_name, author_photo, content_text, published_text, published_at, like_count, comment_count, images, attached_video, first_seen_at, last_seen_at)
VALUES
/* fragment:rows */
ON CONFLICT (post_id) DO UPDATE
SET last_seen_at = EXCLUDED.last_seen_at,
    published_at = COALESCE(p.published_at, EXCLUDED.published_at),
    like_count = EXCLUDED.like_count,
    comment_count = EXCLUDED.comment_count
WHERE (p.like_count, p.comment_count) IS DISTINCT FROM (EXCLUDED.like_count, EXCLUDED.comment_count)
   OR (p.published_at IS NULL AND EXCLUDED.published_at IS NOT NULL)
