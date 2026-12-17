DELETE FROM bot_official_images
WHERE digest IN (
    SELECT digest
    FROM bot_official_images
    WHERE last_used_at <= ?1
    ORDER BY last_used_at
    LIMIT 64
)
