DROP INDEX idx_attachments_removed;

ALTER TABLE attachments DROP COLUMN removed_at;
