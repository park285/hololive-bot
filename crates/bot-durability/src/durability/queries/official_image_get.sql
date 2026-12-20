SELECT content_type, bytes
FROM bot_official_images
WHERE digest = ?1 AND last_used_at > ?2
