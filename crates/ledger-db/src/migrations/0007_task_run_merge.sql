-- 2026-12-01 design finalization: analysis_run + deliver_run merged into task_run.
--
-- Rationale (restore-dry-run-redefinition_plan §1): a user-perceived single
-- action ("run this version once") was split across two tables purely for
-- implementation convenience. Merging into one task_run row with a `phase`
-- field eliminates the user-visible split.
--
-- This migration also rebuilds analysis_dag FKs and task.status per the new
-- state machine. The project is not yet live; all existing rows are
-- disposable, so we drop and recreate (D2=B).

-- Drop the two old run tables first so their FKs no longer block.
DROP TABLE IF EXISTS deliver_run;
DROP TABLE IF EXISTS analysis_run;

-- Rebuild analysis_dag with the corrected FK target (was analysis_run).
DROP TABLE IF EXISTS analysis_dag;
CREATE TABLE analysis_dag (
    dag_id                TEXT PRIMARY KEY,  -- = blob hash prefix (12 chars)
    blob_hash             TEXT NOT NULL,
    note                  TEXT,
    source_task_run_id    TEXT,              -- FK -> task_run(task_run_id); the exploring run that produced this DAG
    dag_schema            TEXT NOT NULL,     -- JSON: nodes + edges
    created_at            TEXT NOT NULL,
    created_by            TEXT NOT NULL,     -- JSON
    FOREIGN KEY (blob_hash) REFERENCES parquet(sha256)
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
CREATE TABLE task_run (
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
    -- Exploring-phase artifacts (NULL on deliverable runs).
    flow_name             TEXT,                  -- e.g. "sales-daily" (AnalysisFlowRef.name)
    script_hash           TEXT,                 -- hash of the flow implementation
    param_hash            TEXT,                  -- hash of the normalized run parameters
    requires_review       INTEGER,               -- bool: whether result rows require human review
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
    source_dag_id         TEXT,                  -- FK -> analysis_dag(dag_id)
    -- The source batch this deliver writes from (frozen at approval time).
    -- Stored as a JSON DataSetRef so deliver can accept either an
    -- ExtractionBatch or a Backup (restore flow, ADR-032).
    source_ref            TEXT,                  -- JSON: DataSetRef
    FOREIGN KEY (task_id) REFERENCES task(task_id),
    FOREIGN KEY (result_hash) REFERENCES parquet(sha256),
    FOREIGN KEY (evidence_hash) REFERENCES parquet(sha256),
    FOREIGN KEY (source_dag_id) REFERENCES analysis_dag(dag_id)
);

-- task: add the state-machine status column.
-- exploring (default, DAG not finalized) -> deliverable (DAG ready) -> archived.
ALTER TABLE task ADD COLUMN status TEXT NOT NULL DEFAULT 'exploring';
