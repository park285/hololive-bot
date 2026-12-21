ALTER TABLE bot_reply_outbox ADD COLUMN media_count INTEGER CHECK (media_count >= 0);
ALTER TABLE bot_reply_outbox ADD COLUMN migrated_media_hash TEXT
    CHECK (length(migrated_media_hash) = 64 AND migrated_media_hash NOT GLOB '*[^0-9a-f]*');

CREATE TABLE bot_reply_outbox_media (
    outbox_id INTEGER NOT NULL REFERENCES bot_reply_outbox (id) ON DELETE CASCADE,
    position INTEGER NOT NULL CHECK (position >= 0),
    data BLOB NOT NULL,
    PRIMARY KEY (outbox_id, position)
) STRICT;

CREATE INDEX idx_bot_reply_outbox_media_upgrade ON bot_reply_outbox (id)
    WHERE media_count IS NULL AND payload IS NOT NULL
      AND json_extract(payload, '$.kind') IN ('image', 'images');

CREATE TRIGGER bot_reply_outbox_media_release
AFTER UPDATE OF payload ON bot_reply_outbox
FOR EACH ROW WHEN NEW.payload IS NULL AND OLD.media_count > 0
BEGIN
    DELETE FROM bot_reply_outbox_media WHERE outbox_id = OLD.id;
END;
