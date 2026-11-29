-- ADR-029: extraction table needs the shard manifest so the read path can
-- reconstruct a full ExtractionRecord from ledger.db without touching JSON.

ALTER TABLE extraction ADD COLUMN files TEXT;  -- JSON array of BatchFile
