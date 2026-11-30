-- ADR-029: initial schema.
-- All table names are singular, aligned with Rust struct naming.

-- 1. connection: connection configuration.
CREATE TABLE connection (
    connection_id TEXT PRIMARY KEY,
    label         TEXT NOT NULL,
    kind          TEXT NOT NULL,          -- postgres / sqlite / snowflake / http / mcp / s3
    config        TEXT NOT NULL,          -- JSON (host/port/database/...)
    created_at    TEXT NOT NULL,
    updated_at    TEXT NOT NULL
);

-- 2. extraction_watermark: current cursor per connection+resource.
CREATE TABLE extraction_watermark (
    connection_id      TEXT NOT NULL,
    resource           TEXT NOT NULL,
    watermark          TEXT NOT NULL,    -- JSON
    updated_at         TEXT NOT NULL,
    last_extraction_id TEXT,
    PRIMARY KEY (connection_id, resource),
    FOREIGN KEY (connection_id) REFERENCES connection(connection_id)
);

-- 3. extraction: a batch read from a customer database.
CREATE TABLE extraction (
    extraction_id    TEXT PRIMARY KEY,
    connection_id    TEXT NOT NULL,
    resource         TEXT NOT NULL,
    write_mode        TEXT NOT NULL,       -- append / replace
    status           TEXT NOT NULL,       -- committed / failed
    primary_key      TEXT,                -- JSON array
    schema           TEXT NOT NULL,       -- JSON array of column schemas
    row_count        INTEGER NOT NULL,
    bytes            INTEGER NOT NULL,
    file_hash        TEXT,                -- FK -> parquet(sha256); blob address + integrity. NULL for failed rows.
    rows_hash        TEXT,                -- logical rows hash (schema+primary_key+rows); dedup only, no FK
    watermark_before TEXT,                -- JSON
    watermark_after  TEXT,                -- JSON
    initiated_by     TEXT NOT NULL,       -- JSON
    retry_of         TEXT,                -- JSON
    run_id           TEXT,
    started_at       TEXT NOT NULL,
    finished_at      TEXT NOT NULL,
    FOREIGN KEY (connection_id) REFERENCES connection(connection_id),
    FOREIGN KEY (file_hash) REFERENCES parquet(sha256)
);

-- 4. analysis_run: one analysis execution (process record).
CREATE TABLE analysis_run (
    analysis_run_id   TEXT PRIMARY KEY,
    flow_name         TEXT NOT NULL,
    script_hash       TEXT NOT NULL,
    param_hash        TEXT NOT NULL,
    requires_review   INTEGER NOT NULL,       -- bool
    inputs            TEXT NOT NULL,          -- JSON array
    schema            TEXT,                   -- JSON array
    row_count         INTEGER,
    result_hash       TEXT,                   -- FK -> parquet(sha256)
    semantic_hash     TEXT,
    evidence_hash     TEXT,                   -- FK -> parquet(sha256)
    review_counts     TEXT,                   -- JSON
    status            TEXT NOT NULL,
    error_code        TEXT,
    initiated_by      TEXT NOT NULL,          -- JSON
    retry_of          TEXT,                   -- JSON
    run_id            TEXT,
    started_at        TEXT NOT NULL,
    finished_at       TEXT NOT NULL,
    FOREIGN KEY (result_hash) REFERENCES parquet(sha256),
    FOREIGN KEY (evidence_hash) REFERENCES parquet(sha256)
);

-- 5. analysis_dag: a finalized DAG product.
CREATE TABLE analysis_dag (
    dag_id                TEXT PRIMARY KEY,  -- = blob hash prefix (12 chars)
    blob_hash             TEXT NOT NULL,
    note                  TEXT,
    source_analysis_run_id TEXT,
    dag_schema            TEXT NOT NULL,     -- JSON: nodes + edges
    created_at            TEXT NOT NULL,
    created_by            TEXT NOT NULL,     -- JSON
    FOREIGN KEY (blob_hash) REFERENCES parquet(sha256),
    FOREIGN KEY (source_analysis_run_id) REFERENCES analysis_run(analysis_run_id)
);

-- 6. deliver_run: one Apply execution (write-back).
CREATE TABLE deliver_run (
    deliver_run_id     TEXT PRIMARY KEY,
    plan             TEXT NOT NULL,          -- JSON: ApplyPlan
    approved_preview TEXT NOT NULL,          -- JSON: ApplyPreview
    rerun_preview    TEXT,                   -- JSON
    second_gate_passed INTEGER,              -- bool nullable
    written_rows     INTEGER,
    reconciliation   TEXT,                   -- JSON
    source_dag_id   TEXT,
    status           TEXT NOT NULL,          -- pending / approved / executed / failed
    created_at      TEXT NOT NULL,
    executed_at      TEXT,
    FOREIGN KEY (source_dag_id) REFERENCES analysis_dag(dag_id)
);

-- 7. parquet: unified content-addressed index of every parquet file.
CREATE TABLE parquet (
    sha256     TEXT PRIMARY KEY,            -- full 64-char hash; filename = first 12
    size_bytes INTEGER NOT NULL,
    row_count  INTEGER,
    created_at TEXT NOT NULL,
    ref_count  INTEGER NOT NULL DEFAULT 0    -- cached reference count for GC
);

-- 8. reference: many-to-many reference index (replaces directory scans).
CREATE TABLE reference (
    id          INTEGER PRIMARY KEY AUTOINCREMENT,
    source_type TEXT NOT NULL,               -- extraction / analysis_run / analysis_dag / deliver_run
    source_id   TEXT NOT NULL,
    target_type TEXT NOT NULL,               -- table / extraction / analysis_run / analysis_dag
    target_id   TEXT NOT NULL,
    UNIQUE (source_type, source_id, target_type, target_id)
);

-- 9. task: task list.
CREATE TABLE task (
    task_id             TEXT PRIMARY KEY,
    description         TEXT NOT NULL,
    status              TEXT NOT NULL,      -- active / done / archived
    derived_from_task_id TEXT,
    created_at          TEXT NOT NULL,
    completed_at        TEXT,
    FOREIGN KEY (derived_from_task_id) REFERENCES task(task_id)
);
