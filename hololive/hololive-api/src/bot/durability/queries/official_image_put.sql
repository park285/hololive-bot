INSERT INTO bot_official_images (digest, content_type, bytes, last_used_at)
VALUES (?1, ?2, ?3, ?4)
ON CONFLICT (digest) DO UPDATE SET last_used_at = excluded.last_used_at
