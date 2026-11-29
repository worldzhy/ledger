-- ADR-029: diff_run + query_run records (replace .ledger/diffs/<id>/manifest.json
-- and .ledger/queries/<id>/manifest.json). The parquet shards still live on
-- disk; only the record moves to the DB.

-- 10. diff_run: one record-level diff execution.
CREATE TABLE diff_run (
    diff_id       TEXT PRIMARY KEY,
    left          TEXT NOT NULL,          -- JSON TableRef
    right         TEXT NOT NULL,          -- JSON TableRef
    key_columns   TEXT,                   -- JSON array
    schema_delta  TEXT,                   -- JSON
    counts        TEXT,                   -- JSON
    result_ref    TEXT,                   -- relative path of result.parquet
    result_hash   TEXT,                   -- FK -> parquet(sha256)
    output_hash   TEXT,
    status        TEXT NOT NULL,          -- succeeded / failed
    error_code    TEXT,
    initiated_by  TEXT NOT NULL,          -- JSON
    retry_of      TEXT,                   -- JSON
    started_at    TEXT NOT NULL,
    finished_at   TEXT NOT NULL,
    FOREIGN KEY (result_hash) REFERENCES parquet(sha256)
);

-- 11. query_run: one local SQL query execution.
CREATE TABLE query_run (
    query_id      TEXT PRIMARY KEY,
    sql           TEXT NOT NULL,
    inputs        TEXT NOT NULL,          -- JSON array of QueryInput
    max_rows      INTEGER NOT NULL,
    status        TEXT NOT NULL,          -- succeeded / failed
    schema        TEXT,                   -- JSON array of ColumnSchema
    row_count     INTEGER,
    bytes         INTEGER,
    result_ref    TEXT,                   -- relative path of result.parquet
    result_hash   TEXT,                   -- FK -> parquet(sha256)
    error_code    TEXT,
    initiated_by  TEXT NOT NULL,          -- JSON
    started_at    TEXT NOT NULL,
    finished_at   TEXT NOT NULL,
    FOREIGN KEY (result_hash) REFERENCES parquet(sha256)
);
