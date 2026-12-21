DROP TRIGGER bot_reply_outbox_media_release;
CREATE TRIGGER bot_reply_outbox_media_release
AFTER UPDATE OF payload ON bot_reply_outbox
FOR EACH ROW WHEN NEW.payload IS NULL AND OLD.payload IS NOT NULL
BEGIN
    DELETE FROM bot_reply_outbox_media WHERE outbox_id = OLD.id;
END;

DELETE FROM bot_reply_outbox_media
WHERE EXISTS (
    SELECT 1 FROM bot_reply_outbox
    WHERE id = bot_reply_outbox_media.outbox_id AND payload IS NULL
);
