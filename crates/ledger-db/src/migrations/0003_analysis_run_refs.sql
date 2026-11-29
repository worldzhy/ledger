-- ADR-029: analysis_run needs relative paths so the read path can rebuild
-- an AnalysisRecord pointing at its result/evidence parquet files.

ALTER TABLE analysis_run ADD COLUMN result_ref TEXT;   -- e.g. "result.parquet"
ALTER TABLE analysis_run ADD COLUMN evidence_ref TEXT; -- e.g. "evidence.parquet"
