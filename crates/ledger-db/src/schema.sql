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
    sha256     TEXT PRIMARY KEY CHECK (length(sha256) = 64 AND sha256 NOT GLOB '*[^0-9a-f]*'),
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
    result_hash   TEXT CHECK (result_hash IS NULL OR (length(result_hash) = 64 AND result_hash NOT GLOB '*[^0-9a-f]*')),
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
-- share one table so a transform product is always resolved by result_hash
-- through the content-addressed parquet catalog.
CREATE TABLE IF NOT EXISTS transform_run (
    transform_id    TEXT PRIMARY KEY,
    kind            TEXT NOT NULL,        -- 'adhoc' | 'declared'
    node_id         TEXT,                 -- DAG node id; declared only
    parent_run_id   TEXT,                 -- task_run that executed the node; declared only
    name            TEXT NOT NULL,        -- DAG node id or TransformScript name
    implementation  TEXT NOT NULL,        -- SQL or Python body
    script_hash     TEXT NOT NULL,        -- hash of the implementation
    inputs          TEXT NOT NULL,        -- JSON array of TransformInput
    requires_review INTEGER NOT NULL,     -- bool
    reviewable_columns TEXT NOT NULL DEFAULT '[]', -- JSON array of Resolve whitelist
    status          TEXT NOT NULL,        -- succeeded / failed
    error_code      TEXT,
    initiated_by    TEXT NOT NULL,        -- JSON
    retry_of        TEXT,                 -- JSON
    schema          TEXT,                 -- JSON array of ColumnSchema
    row_count       INTEGER,
    bytes           INTEGER,              -- size of result.parquet
    result_hash     TEXT CHECK (result_hash IS NULL OR (length(result_hash) = 64 AND result_hash NOT GLOB '*[^0-9a-f]*')),
    semantic_hash   TEXT,
    evidence_hash   TEXT CHECK (evidence_hash IS NULL OR (length(evidence_hash) = 64 AND evidence_hash NOT GLOB '*[^0-9a-f]*')),
    max_rows        INTEGER,              -- ad-hoc row cap
    started_at      TEXT NOT NULL,
    finished_at     TEXT NOT NULL,
    UNIQUE (transform_id, result_hash),
    CHECK ((status = 'succeeded' AND result_hash IS NOT NULL) OR (status = 'failed' AND result_hash IS NULL)),
    FOREIGN KEY (result_hash) REFERENCES parquet(sha256),
    FOREIGN KEY (evidence_hash) REFERENCES parquet(sha256)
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
    description     TEXT NOT NULL DEFAULT '', -- Markdown task intent, shared by user and agent
    description_revision INTEGER NOT NULL DEFAULT 0, -- optimistic lock and current intent revision
    dag             TEXT,               -- JSON: the stored {nodes, edges} DAG; NULL before the first finalization
    dag_description_revision INTEGER,   -- intent revision confirmed with the stored DAG; NULL before confirmation
    status          TEXT NOT NULL DEFAULT 'exploring',
    pinned          INTEGER NOT NULL DEFAULT 0,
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
    -- Deliverable-phase artifacts (NULL on exploring runs).
    plan                  TEXT,                  -- JSON: DeliverPlan
    approved_row_impact   TEXT,                  -- JSON: RowImpact (first gate / N)
    rerun_row_impact      TEXT,                  -- JSON: RowImpact (second gate / M)
    second_gate_passed    INTEGER,               -- bool
    written_rows          INTEGER,
    reconciliation        TEXT,                  -- JSON: DeliverReconciliation
    dag_state             TEXT,                  -- JSON: stepwise pause state (current node index + completed nodes + pause reason); NULL until a stepwise run pauses
    -- The source dataset this deliver writes from (frozen at approval time).
    -- Stored as a JSON DatasetRef so deliver can accept an extraction batch,
    -- a transform result (ADR-038) or a backup (restore flow, ADR-032).
    source_ref            TEXT,                  -- JSON: DataSetRef
    FOREIGN KEY (task_id) REFERENCES task(task_id)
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

CREATE TRIGGER IF NOT EXISTS transform_result_immutable
BEFORE UPDATE OF result_hash, evidence_hash, semantic_hash ON transform_run
BEGIN
    SELECT RAISE(ABORT, 'transform result hashes are immutable');
END;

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

-- Conversation state and model/tool transcript. Messages are incrementally
-- appended; tool calls requested by the model remain separate from audit rows.
CREATE TABLE IF NOT EXISTS conversation_session (
    session_id TEXT PRIMARY KEY,
    title      TEXT NOT NULL,
    pinned     INTEGER NOT NULL DEFAULT 0 CHECK (pinned IN (0, 1)),
    created_at TEXT NOT NULL,
    updated_at TEXT NOT NULL
);

CREATE TABLE IF NOT EXISTS conversation_message (
    message_id   TEXT PRIMARY KEY,
    session_id   TEXT NOT NULL,
    ordinal      INTEGER NOT NULL CHECK (ordinal >= 0),
    role         TEXT NOT NULL CHECK (role IN ('system', 'user', 'assistant', 'tool')),
    created_at   TEXT NOT NULL,
    content      TEXT NOT NULL,
    tool_call_id TEXT,
    tool_name    TEXT,
    tool_result  TEXT,
    UNIQUE (session_id, ordinal),
    FOREIGN KEY (session_id) REFERENCES conversation_session(session_id) ON DELETE CASCADE
);

CREATE TABLE IF NOT EXISTS message_tool_call (
    session_id TEXT NOT NULL,
    message_id TEXT NOT NULL,
    ordinal    INTEGER NOT NULL CHECK (ordinal >= 0),
    call_id    TEXT NOT NULL,
    tool       TEXT NOT NULL,
    arguments  TEXT NOT NULL,
    PRIMARY KEY (message_id, ordinal),
    UNIQUE (message_id, call_id),
    FOREIGN KEY (message_id) REFERENCES conversation_message(message_id) ON DELETE CASCADE,
    FOREIGN KEY (session_id) REFERENCES conversation_session(session_id) ON DELETE CASCADE
);

CREATE TABLE IF NOT EXISTS tool_call (
    call_id         TEXT PRIMARY KEY,
    session_id      TEXT NOT NULL,
    message_id      TEXT,
    run_id          TEXT,
    task_run_id     TEXT,
    tool            TEXT NOT NULL,
    target          TEXT NOT NULL,
    category        TEXT NOT NULL,
    request_summary TEXT NOT NULL,
    request_hash    TEXT NOT NULL,
    approval        TEXT,
    authorization   TEXT,
    status          TEXT NOT NULL,
    bytes_in        INTEGER NOT NULL,
    bytes_out       INTEGER NOT NULL,
    artifact_path   TEXT,
    artifact_hash   TEXT,
    row_count       INTEGER,
    error_code      TEXT,
    error_message   TEXT,
    started_at      TEXT NOT NULL,
    finished_at     TEXT NOT NULL,
    duration_ms     INTEGER NOT NULL,
    FOREIGN KEY (session_id) REFERENCES conversation_session(session_id),
    FOREIGN KEY (message_id) REFERENCES conversation_message(message_id)
);

CREATE TABLE IF NOT EXISTS context_record (
    context_id       INTEGER PRIMARY KEY AUTOINCREMENT,
    session_id       TEXT NOT NULL,
    run_id           TEXT,
    endpoint         TEXT NOT NULL,
    model            TEXT NOT NULL,
    layers           TEXT NOT NULL,
    files            INTEGER NOT NULL,
    bytes            INTEGER NOT NULL,
    hash             TEXT NOT NULL,
    rules_version    TEXT NOT NULL,
    recorded_at      TEXT NOT NULL,
    estimated_tokens INTEGER NOT NULL DEFAULT 0,
    token_budget     INTEGER,
    trimmed_files    INTEGER NOT NULL DEFAULT 0,
    compressed_files INTEGER NOT NULL DEFAULT 0,
    FOREIGN KEY (session_id) REFERENCES conversation_session(session_id)
);

CREATE TABLE IF NOT EXISTS context_file_detail (
    context_id        INTEGER NOT NULL,
    ordinal           INTEGER NOT NULL,
    path              TEXT NOT NULL,
    layers            TEXT NOT NULL,
    columns           INTEGER NOT NULL,
    rows              INTEGER NOT NULL,
    sampled_rows      INTEGER NOT NULL,
    sampled_columns   TEXT NOT NULL,
    sensitive_columns TEXT NOT NULL,
    estimated_tokens  INTEGER NOT NULL DEFAULT 0,
    document          TEXT,
    PRIMARY KEY (context_id, ordinal),
    FOREIGN KEY (context_id) REFERENCES context_record(context_id) ON DELETE CASCADE
);

-- Independent container Run aggregate. task_run remains a separate aggregate.
CREATE TABLE IF NOT EXISTS run (
    run_id               TEXT PRIMARY KEY,
    started_at           TEXT NOT NULL,
    finished_at          TEXT NOT NULL,
    duration_ms          INTEGER NOT NULL,
    engine               TEXT NOT NULL,
    engine_version       TEXT NOT NULL,
    image                TEXT NOT NULL,
    image_digest         TEXT NOT NULL,
    network              TEXT NOT NULL,
    limits               TEXT NOT NULL,
    command              TEXT NOT NULL,
    task_id              TEXT,
    working_directory    TEXT NOT NULL,
    exit_code            INTEGER,
    timed_out            INTEGER NOT NULL CHECK (timed_out IN (0, 1)),
    stdout_path          TEXT NOT NULL,
    stderr_path          TEXT NOT NULL,
    content_hash         TEXT NOT NULL,
    dependency_lock_hash TEXT,
    dependencies         TEXT,
    deliver              TEXT
);

CREATE TABLE IF NOT EXISTS run_mount (
    run_id  TEXT NOT NULL,
    ordinal INTEGER NOT NULL,
    mount   TEXT NOT NULL,
    PRIMARY KEY (run_id, ordinal),
    FOREIGN KEY (run_id) REFERENCES run(run_id) ON DELETE CASCADE
);

CREATE TABLE IF NOT EXISTS run_artifact (
    run_id       TEXT NOT NULL,
    path         TEXT NOT NULL,
    size_bytes   INTEGER NOT NULL,
    content_hash TEXT NOT NULL,
    change       TEXT NOT NULL CHECK (change IN ('created', 'modified', 'deleted')),
    PRIMARY KEY (run_id, path),
    FOREIGN KEY (run_id) REFERENCES run(run_id) ON DELETE CASCADE
);

CREATE TABLE IF NOT EXISTS run_verification (
    run_id       TEXT PRIMARY KEY,
    rules_hash   TEXT NOT NULL,
    rules        TEXT NOT NULL,
    applicable   INTEGER NOT NULL CHECK (applicable IN (0, 1)),
    passed       INTEGER NOT NULL CHECK (passed IN (0, 1)),
    evaluated_at TEXT NOT NULL,
    duration_ms  INTEGER NOT NULL,
    FOREIGN KEY (run_id) REFERENCES run(run_id) ON DELETE CASCADE
);

CREATE TABLE IF NOT EXISTS run_rule_result (
    run_id  TEXT NOT NULL,
    ordinal INTEGER NOT NULL,
    rule    TEXT NOT NULL,
    target  TEXT NOT NULL,
    status  TEXT NOT NULL CHECK (status IN ('passed', 'failed', 'error')),
    detail  TEXT NOT NULL,
    PRIMARY KEY (run_id, ordinal),
    FOREIGN KEY (run_id) REFERENCES run_verification(run_id) ON DELETE CASCADE
);

CREATE TABLE IF NOT EXISTS snapshot (
    snapshot_id TEXT PRIMARY KEY,
    run_id      TEXT NOT NULL UNIQUE,
    granularity TEXT NOT NULL CHECK (granularity = 'full'),
    path        TEXT NOT NULL,
    file_count  INTEGER NOT NULL,
    total_bytes INTEGER NOT NULL,
    FOREIGN KEY (run_id) REFERENCES run(run_id) ON DELETE CASCADE
);

CREATE TABLE IF NOT EXISTS snapshot_file (
    snapshot_id  TEXT NOT NULL,
    kind         TEXT NOT NULL CHECK (kind IN ('root', 'generated')),
    logical_path TEXT NOT NULL,
    content_hash TEXT NOT NULL CHECK (length(content_hash) = 64 AND content_hash NOT GLOB '*[^0-9a-f]*'),
    PRIMARY KEY (snapshot_id, kind, logical_path),
    FOREIGN KEY (snapshot_id) REFERENCES snapshot(snapshot_id) ON DELETE CASCADE
);

-- Review is an ordered, immutable database log. It never rewrites Parquet.
CREATE TABLE IF NOT EXISTS review_entry (
    transform_id TEXT NOT NULL,
    sequence     INTEGER NOT NULL CHECK (sequence >= 0),
    result_hash  TEXT NOT NULL CHECK (length(result_hash) = 64 AND result_hash NOT GLOB '*[^0-9a-f]*'),
    row_id       TEXT NOT NULL,
    action       TEXT NOT NULL,
    actor        TEXT NOT NULL,
    at           TEXT NOT NULL,
    note         TEXT,
    PRIMARY KEY (transform_id, sequence),
    FOREIGN KEY (transform_id, result_hash)
        REFERENCES transform_run(transform_id, result_hash)
);

-- Imported files and Task scripts are immutable content versions. Their
-- catalog owns physical paths; callers use ids/logical paths plus hashes.
CREATE TABLE IF NOT EXISTS imported_file (
    imported_file_id TEXT PRIMARY KEY,
    filename         TEXT NOT NULL,
    content_hash     TEXT NOT NULL CHECK (length(content_hash) = 64 AND content_hash NOT GLOB '*[^0-9a-f]*'),
    size_bytes       INTEGER NOT NULL,
    format           TEXT NOT NULL,
    imported_at      TEXT NOT NULL
);

CREATE TABLE IF NOT EXISTS script (
    script_hash TEXT NOT NULL CHECK (length(script_hash) = 64 AND script_hash NOT GLOB '*[^0-9a-f]*'),
    language    TEXT NOT NULL CHECK (language IN ('sql', 'python')),
    source      TEXT NOT NULL,
    created_at  TEXT NOT NULL,
    PRIMARY KEY (script_hash, language)
);

-- Named immutable definitions for conversational transforms. The source lives
-- in the script content catalog; repeated writes may share content but not IDs.
CREATE TABLE IF NOT EXISTS transform_script (
    script_id   TEXT PRIMARY KEY,
    name        TEXT NOT NULL,
    language    TEXT NOT NULL CHECK (language IN ('sql', 'python')),
    script_hash TEXT NOT NULL,
    created_at  TEXT NOT NULL,
    FOREIGN KEY (script_hash, language) REFERENCES script(script_hash, language)
);

CREATE TABLE IF NOT EXISTS generated_file_version (
    logical_path TEXT NOT NULL,
    content_hash TEXT NOT NULL CHECK (length(content_hash) = 64 AND content_hash NOT GLOB '*[^0-9a-f]*'),
    size_bytes   INTEGER NOT NULL,
    session_id   TEXT,
    run_id       TEXT,
    created_at   TEXT NOT NULL,
    PRIMARY KEY (logical_path, content_hash)
);

CREATE TABLE IF NOT EXISTS generated_file (
    logical_path TEXT PRIMARY KEY,
    current_hash TEXT NOT NULL CHECK (length(current_hash) = 64 AND current_hash NOT GLOB '*[^0-9a-f]*'),
    size_bytes   INTEGER NOT NULL,
    source       TEXT NOT NULL,
    updated_at   TEXT NOT NULL,
    FOREIGN KEY (logical_path, current_hash)
        REFERENCES generated_file_version(logical_path, content_hash)
);

-- Connection discovery snapshots and project policy share the project DB.
CREATE TABLE IF NOT EXISTS connection_catalog (
    connection_id TEXT PRIMARY KEY,
    discovered_at TEXT NOT NULL,
    fingerprint   TEXT NOT NULL,
    FOREIGN KEY (connection_id) REFERENCES connection(connection_id) ON DELETE CASCADE
);

CREATE TABLE IF NOT EXISTS connection_resource (
    connection_id TEXT NOT NULL,
    resource      TEXT NOT NULL,
    kind          TEXT NOT NULL,
    write_mode    TEXT NOT NULL,
    schema        TEXT,
    primary_key   TEXT NOT NULL,
    PRIMARY KEY (connection_id, resource),
    FOREIGN KEY (connection_id) REFERENCES connection_catalog(connection_id) ON DELETE CASCADE
);

CREATE TABLE IF NOT EXISTS project_policy (
    policy_id INTEGER PRIMARY KEY CHECK (policy_id = 1),
    version   INTEGER NOT NULL,
    context   TEXT NOT NULL
);

CREATE TABLE IF NOT EXISTS policy_grant (
    tool       TEXT NOT NULL,
    target     TEXT NOT NULL,
    category   TEXT NOT NULL,
    created_at TEXT NOT NULL,
    PRIMARY KEY (tool, target, category)
);

CREATE TABLE IF NOT EXISTS connection_policy_grant (
    connection_id TEXT NOT NULL,
    resource      TEXT NOT NULL,
    action        TEXT NOT NULL CHECK (action IN ('read', 'write')),
    fingerprint   TEXT NOT NULL,
    created_at    TEXT NOT NULL,
    PRIMARY KEY (connection_id, resource, action, fingerprint),
    FOREIGN KEY (connection_id) REFERENCES connection(connection_id) ON DELETE CASCADE
);

CREATE TRIGGER IF NOT EXISTS tool_call_immutable_update
BEFORE UPDATE ON tool_call BEGIN SELECT RAISE(ABORT, 'tool_call is immutable'); END;
CREATE TRIGGER IF NOT EXISTS tool_call_immutable_delete
BEFORE DELETE ON tool_call BEGIN SELECT RAISE(ABORT, 'tool_call is immutable'); END;
CREATE TRIGGER IF NOT EXISTS context_record_immutable_update
BEFORE UPDATE ON context_record BEGIN SELECT RAISE(ABORT, 'context_record is immutable'); END;
CREATE TRIGGER IF NOT EXISTS context_record_immutable_delete
BEFORE DELETE ON context_record BEGIN SELECT RAISE(ABORT, 'context_record is immutable'); END;
CREATE TRIGGER IF NOT EXISTS review_entry_immutable_update
BEFORE UPDATE ON review_entry BEGIN SELECT RAISE(ABORT, 'review_entry is immutable'); END;
CREATE TRIGGER IF NOT EXISTS review_entry_immutable_delete
BEFORE DELETE ON review_entry BEGIN SELECT RAISE(ABORT, 'review_entry is immutable'); END;
CREATE TRIGGER IF NOT EXISTS run_verification_immutable_update
BEFORE UPDATE ON run_verification BEGIN SELECT RAISE(ABORT, 'run_verification is immutable'); END;
CREATE TRIGGER IF NOT EXISTS run_verification_immutable_delete
BEFORE DELETE ON run_verification BEGIN SELECT RAISE(ABORT, 'run_verification is immutable'); END;
CREATE TRIGGER IF NOT EXISTS run_rule_result_immutable_update
BEFORE UPDATE ON run_rule_result BEGIN SELECT RAISE(ABORT, 'run_rule_result is immutable'); END;
CREATE TRIGGER IF NOT EXISTS run_rule_result_immutable_delete
BEFORE DELETE ON run_rule_result BEGIN SELECT RAISE(ABORT, 'run_rule_result is immutable'); END;
