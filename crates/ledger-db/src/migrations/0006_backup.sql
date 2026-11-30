-- ADR-032: backup table — references the unified parquet blob store.
-- Backup does not store files independently; it references parquet(sha256).
-- task_run_id FK points to task_run (the merged run entity, migration 0007);
-- it stays NULL until the run finalizes — a dry-run backup may never be approved.

CREATE TABLE backup (
    backup_id       TEXT PRIMARY KEY,
    parquet_hash    TEXT NOT NULL,          -- FK -> parquet(sha256)
    task_run_id     TEXT,                   -- FK -> task_run(task_run_id); NULL until the run finalizes
    target_table    TEXT NOT NULL,
    created_at      TEXT NOT NULL,
    FOREIGN KEY (parquet_hash) REFERENCES parquet(sha256)
);
