-- Editing a post or comment can remove individual images. A removed row is
-- hidden from every response at once and purged, with its stored objects,
-- after the same retention period as media of deleted content.

ALTER TABLE attachments ADD COLUMN removed_at timestamptz;

CREATE INDEX idx_attachments_removed ON attachments (removed_at)
    WHERE removed_at IS NOT NULL;

COMMENT ON COLUMN attachments.removed_at IS
    'Set when an edit removes the image from its content. NULL means it is part of the content.';
