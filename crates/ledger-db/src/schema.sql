--! Full schema for ledger.db (dev stage, data disposable).
--!
--! History: this used to be a chained migration set (0001-0008). With the
--! app not yet live and every project DB holding throwaway data, we replaced
--! it with a single consolidated schema. open() stamps user_version to
--! SCHEMA_VERSION; if an existing DB's user_version mismatches, the file is
--! deleted and rebuilt from scratch. When we enter external testing we will
--! freeze this file as the baseline (0001) and go back to incremental
--! migrations.

-- connection: connection configuration.
CREATE TABLE IF NOT EXISTS connection (
    connection_id TEXT PRIMARY KEY,
    label         TEXT NOT NULL,
    kind          TEXT NOT NULL,          -- postgres / sqlite / snowflake / http / mcp / s3
    config        TEXT NOT NULL,          -- JSON (host/port/database/...)
    created_at    TEXT NOT NULL,
    updated_at    TEXT NOT NULL
);

-- extraction_watermark: current cursor per connection+resource.
CREATE TABLE IF NOT EXISTS extraction_watermark (
    connection_id      TEXT NOT NULL,
    resource           TEXT NOT NULL,
    watermark          TEXT NOT NULL,    -- JSON
    updated_at         TEXT NOT NULL,
    last_extraction_id TEXT,
    PRIMARY KEY (connection_id, resource),
    FOREIGN KEY (connection_id) REFERENCES connection(connection_id)
);

-- extraction: a batch read from a customer database.
CREATE TABLE IF NOT EXISTS extraction (
    extraction_id    TEXT PRIMARY KEY,
    connection_id    TEXT NOT NULL,
    resource         TEXT NOT NULL,
    write_mode       TEXT NOT NULL,       -- append / replace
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
    task_run_id      TEXT,                -- the task_run this extraction belongs to
    started_at       TEXT NOT NULL,
    finished_at      TEXT NOT NULL,
    files            TEXT,                -- JSON array of BatchFile (shard manifest)
    FOREIGN KEY (connection_id) REFERENCES connection(connection_id),
    FOREIGN KEY (file_hash) REFERENCES parquet(sha256)
);

-- parquet: unified content-addressed index of every parquet file.
CREATE TABLE IF NOT EXISTS parquet (
    sha256     TEXT PRIMARY KEY,            -- full 64-char hash; filename = first 12
    size_bytes INTEGER NOT NULL,
    row_count  INTEGER,
    created_at TEXT NOT NULL
);

-- diff_run: one record-level diff execution.
CREATE TABLE IF NOT EXISTS diff_run (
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

-- transform_run: one transform execution — the T stage of every ETL path.
--
-- Ad-hoc SQL (`kind = 'adhoc'`) and declared DAG nodes (`kind = 'declared'`)
-- share one table so a transform product is always resolvable the same way:
-- `.ledger/transforms/<transform_id>/result.parquet`, pinned by semantic hash.
CREATE TABLE IF NOT EXISTS transform_run (
    transform_id    TEXT PRIMARY KEY,
    kind            TEXT NOT NULL,        -- 'adhoc' | 'declared'
    node_id         TEXT,                 -- DAG node id; declared only
    parent_run_id   TEXT,                 -- task_run that executed the node; declared only
    name            TEXT NOT NULL,        -- node id, or 'adhoc'
    implementation  TEXT NOT NULL,        -- SQL or Python body
    script_hash     TEXT NOT NULL,        -- hash of the implementation
    inputs          TEXT NOT NULL,        -- JSON array of TransformInput
    requires_review INTEGER NOT NULL,     -- bool
    status          TEXT NOT NULL,        -- succeeded / failed
    error_code      TEXT,
    initiated_by    TEXT NOT NULL,        -- JSON
    retry_of        TEXT,                 -- JSON
    schema          TEXT,                 -- JSON array of ColumnSchema
    row_count       INTEGER,
    bytes           INTEGER,              -- size of result.parquet
    result_ref      TEXT,                 -- relative path of result.parquet
    result_hash     TEXT,                 -- FK -> parquet(sha256)
    semantic_hash   TEXT,
    evidence_ref    TEXT,                 -- relative path of evidence.parquet
    review_counts   TEXT,                 -- JSON
    max_rows        INTEGER,              -- ad-hoc row cap
    started_at      TEXT NOT NULL,
    finished_at     TEXT NOT NULL,
    FOREIGN KEY (result_hash) REFERENCES parquet(sha256)
);

-- task: repeatable task aligned to the Task state machine (exploring -> deliverable -> archived).
-- Placed before task_run because task_run carries a FK back to task.
CREATE TABLE IF NOT EXISTS task (
    task_id         TEXT PRIMARY KEY,
    name            TEXT NOT NULL,
    command         TEXT NOT NULL,
    network         TEXT NOT NULL,       -- NetworkPolicy serialized as string
    origin_run_id   TEXT NOT NULL,
    provenance      TEXT,               -- JSON: task provenance (session/template); never an execution spec
    dag             TEXT,               -- JSON: the single finalized {nodes, edges} DAG; NULL while exploring candidate DAGs in-session
    status          TEXT NOT NULL DEFAULT 'exploring',
    created_at      TEXT NOT NULL
);

-- task_run: one row per execution of a task (exploring or deliverable phase).
--
-- Status is shared across phases; only certain statuses are valid per phase
-- (enforced by the application layer, not by CHECK constraints — sqlite
-- CHECKs are too brittle for state machines that keep evolving).
--
-- Common fields carry the audit trail; deliverable-only fields (plan,
-- approved_row_impact, rerun_row_impact, second_gate_passed, written_rows,
-- reconciliation) are NULL on exploring runs.
CREATE TABLE IF NOT EXISTS task_run (
    task_run_id           TEXT PRIMARY KEY,
    task_id               TEXT,                  -- FK -> task(task_id); NULL for exploring runs not yet tied to a finalized task
    phase                 TEXT NOT NULL,         -- 'exploring' | 'deliverable'
    status                TEXT NOT NULL,
                          -- exploring:    dry_running | ready | cancelled
                          -- deliverable:  running | awaiting_confirmation | completed | failed | cancelled
    -- Generic run audit (shared by both phases).
    inputs                TEXT,                  -- JSON array; NULL for deliverable runs that only replay the frozen plan
    initiated_by          TEXT NOT NULL,         -- JSON
    retry_of              TEXT,                  -- JSON
    started_at            TEXT NOT NULL,
    finished_at           TEXT,
    error_code            TEXT,
    -- Exploring-phase artifacts (NULL on deliverable runs). Transform products
    -- are no longer stored here: they live in `transform_run`.
    flow_name             TEXT,                  -- reserved
    script_hash           TEXT,                  -- reserved
    requires_review       INTEGER,               -- reserved
    result_ref            TEXT,                  -- relative parquet path, e.g. "result.parquet"
    result_hash           TEXT,                  -- FK -> parquet(sha256)
    schema                TEXT,                  -- JSON array of ColumnSchema
    row_count             INTEGER,
    semantic_hash         TEXT,
    evidence_ref          TEXT,
    evidence_hash         TEXT,                  -- FK -> parquet(sha256)
    review_counts         TEXT,                  -- JSON
    -- Deliverable-phase artifacts (NULL on exploring runs).
    plan                  TEXT,                  -- JSON: DeliverPlan
    approved_row_impact   TEXT,                  -- JSON: RowImpact (first gate / N)
    rerun_row_impact      TEXT,                  -- JSON: RowImpact (second gate / M)
    second_gate_passed    INTEGER,               -- bool
    written_rows          INTEGER,
    reconciliation        TEXT,                  -- JSON: DeliverReconciliation
    dag_state             TEXT,                  -- JSON: stepwise pause state (current node index + completed nodes + pause reason); NULL until a stepwise run pauses
    -- The source batch this deliver writes from (frozen at approval time).
    -- Stored as a JSON DataSetRef so deliver can accept either an
    -- ExtractionBatch or a Backup (restore flow, ADR-032).
    source_ref            TEXT,                  -- JSON: DataSetRef
    FOREIGN KEY (task_id) REFERENCES task(task_id),
    FOREIGN KEY (result_hash) REFERENCES parquet(sha256),
    FOREIGN KEY (evidence_hash) REFERENCES parquet(sha256)
);

-- task_run_deliverable: one row per load node of a deliverable DAG run.
--
-- A run is the whole graph; each load node (sink) is an independently
-- measurable, approvable and retryable deliverable — the Airflow
-- task_instance / dbt node-result model. Plans are never merged: two sinks
-- writing the same target are rejected at finalize time, so one sink's
-- approval basis can never leak into another's.
--
-- Statuses:
--   awaiting_confirmation  dry run measured, waiting for the user to approve
--   approved               the user approved this sink's plan and row impact
--   running                the execute pass is writing this sink
--   completed              written and reconciled
--   failed                 the dry run or the write failed; re-preview to retry
--   cancelled              the run was discarded
CREATE TABLE IF NOT EXISTS task_run_deliverable (
    task_run_id         TEXT NOT NULL,
    node_id             TEXT NOT NULL,          -- the load node this deliverable belongs to
    status              TEXT NOT NULL,
    plan                TEXT NOT NULL,          -- JSON: DeliverPlan (frozen, never merged across sinks)
    rows_path           TEXT,                   -- project-relative parquet the write reads from
    approved_row_impact TEXT,                   -- JSON: RowImpact measured by preview / approved by the user
    rerun_row_impact    TEXT,                   -- JSON: RowImpact re-measured by the second gate
    second_gate_passed  INTEGER,                -- bool
    written_rows        INTEGER,
    reconciliation      TEXT,                   -- JSON: DeliverReconciliation
    error_code          TEXT,
    started_at          TEXT NOT NULL,
    finished_at         TEXT,
    PRIMARY KEY (task_run_id, node_id),
    FOREIGN KEY (task_run_id) REFERENCES task_run(task_run_id)
);

-- backup: before-image captured during deliver dry-run (ADR-032).
-- connection_id is a soft reference (no FK) so deleting a connection must
-- not break backup history.
CREATE TABLE IF NOT EXISTS backup (
    backup_id       TEXT PRIMARY KEY,
    file_hash       TEXT NOT NULL,          -- FK -> parquet(sha256); blob address + integrity
    rows_hash       TEXT,                   -- logical rows hash; dedup only, no FK
    task_run_id     TEXT,                   -- FK -> task_run(task_run_id); NULL until the run finalizes
    target_table    TEXT NOT NULL,
    connection_id   TEXT,                   -- soft reference; restore prefill, user may override
    started_at      TEXT NOT NULL,
    finished_at     TEXT NOT NULL,
    FOREIGN KEY (file_hash) REFERENCES parquet(sha256),
    FOREIGN KEY (task_run_id) REFERENCES task_run(task_run_id)
);
