-- Backup records the target connection its before-image was captured
-- against, so a restore can prefill "write back to the same connection"
-- without asking the user. Soft reference: no FK on purpose — deleting a
-- connection must not break backup history; the value falls back to NULL
-- for rows captured before this migration.

ALTER TABLE backup ADD COLUMN connection_id TEXT;
