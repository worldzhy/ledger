-- ADR-032: backup table — references the unified parquet blob store.
-- Backup does not store files independently; it references parquet(sha256).

CREATE TABLE backup (
    backup_id       TEXT PRIMARY KEY,
    parquet_hash    TEXT NOT NULL,          -- FK -> parquet(sha256)
    deliver_run_id  TEXT,                   -- FK -> deliver_run(deliver_run_id); NULL until the run finalizes
    target_table    TEXT NOT NULL,
    created_at      TEXT NOT NULL,
    FOREIGN KEY (parquet_hash) REFERENCES parquet(sha256),
    FOREIGN KEY (deliver_run_id) REFERENCES deliver_run(deliver_run_id)
);
