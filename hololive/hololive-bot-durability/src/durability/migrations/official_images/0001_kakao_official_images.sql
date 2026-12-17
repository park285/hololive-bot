CREATE TABLE bot_official_images (
    digest BLOB NOT NULL PRIMARY KEY CHECK (length(digest) = 32),
    content_type TEXT NOT NULL CHECK (content_type IN ('image/png', 'image/jpeg', 'image/gif', 'image/webp')),
    bytes BLOB NOT NULL CHECK (length(bytes) > 0),
    last_used_at INTEGER NOT NULL
) STRICT;

CREATE INDEX idx_bot_official_images_last_used ON bot_official_images (last_used_at);
