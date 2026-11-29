-- ADR-029: task table schema was misaligned with RepeatableTask.
-- Old schema (description/status/completed_at) described a generic "task list".
-- Actual RepeatableTask fields: id, name, command, network, origin_run_id,
-- created_at, analysis (optional JSON spec).
--
-- The table is empty (no code ever wrote to it), so we drop and recreate.

DROP TABLE IF EXISTS task;

CREATE TABLE task (
    task_id         TEXT PRIMARY KEY,
    name            TEXT NOT NULL,
    command         TEXT NOT NULL,
    network         TEXT NOT NULL,       -- NetworkPolicy serialized as string
    origin_run_id   TEXT NOT NULL,
    analysis_spec    TEXT,               -- TaskAnalysisSpec as JSON, nullable
    created_at      TEXT NOT NULL
);
