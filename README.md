# ledger

ledger — data workspace.

A desktop workspace for general business data processing, powered by an agent.

## What it is

ledger lets a user describe a data task in business language. The agent inspects
the workspace, writes and runs code, shows the artifacts, and iterates. Every run
is recorded and reproducible.

The product is not a declarative pipeline builder. There is no fixed node
contract and no mandatory graph. A dependency graph exists only as a read-only
view derived from what actually ran.

## Status

The first vertical slice is implemented: engine detection, base image
bootstrap, capability self-check, workspace selection, containerized execution,
run records, and the agent loop that reads and writes workspace files, runs code
through the same execution path, and iterates on the results. Runs are verified
against `ledger.checks.json`, artifacts can be previewed in place, and successful
runs can be frozen into repeatable tasks. Decisions are recorded as ADRs under
`.trae/documents/decisions/`. Open questions are tracked in
`.trae/documents/backlog.md`.

The data-ingestion slice is implemented (P1–P5): the connector host discovers
and extracts resources from PostgreSQL, SQLite, S3, HTTP and Snowflake into
Parquet batches, with record-level diffs and reference-safe cleanup of
extractions and query results.

## Decision summary

| Area | Decision |
| --- | --- |
| Platform | macOS first, Tauri desktop application |
| Execution | Arbitrary code inside a container, shell as a first-class tool |
| Sandbox | Workspace is the only mount, no fallback to host execution |
| Container engines | Podman and Docker Desktop |
| Runtime supply | Reuse the host engine, no bundled runtime |
| Base image | Bootstrap toolchain plus pandas/openpyxl/pyarrow/pdfplumber and CJK fonts; project dependencies installed per project |
| Autonomy | Standard mode, full snapshots (last 20 kept), budget limits, approvals outside the container |
| External access | Offline by default; per-run opt-in for the container, host-side tools behind approvals |
| Dependency graph | Read-only view derived from runtime observation |
| Data channel | Large objects move as file paths, never through IPC |
| Type source | Defined once in Rust, generates TypeScript and JSON Schema |
| Verification | Reconciliation and conservation checks as a first-class capability |

## Repository layout

```
crates/ledger-types/              Domain types and the TypeScript/JSON Schema exporters
crates/ledger-error-codes/        Shared error vocabulary and retry semantics
crates/ledger-db/                 Per-project SQLite metadata and blob indexes
crates/ledger-parquet-io/         Parquet encoding, logical types and content hashes
crates/ledger-parquet-catalog/    Content-addressed dataset catalog and retention
crates/ledger-file-reader/        CSV/TSV/XLSX/XLS/JSON/JSONL/Parquet readers
crates/ledger-workspace/          DAG, extraction, diff, transform, deliver and restore services
crates/ledger-connector-protocol/ Connector host wire protocol
crates/ledger-connector-runtime/  Connector companion process and connector implementations
crates/ledger-connector-client/   Control-plane client for the connector companion
crates/ledger-tabular-protocol/   Query worker wire protocol and build handshake
crates/ledger-tabular-engine/     DuckDB query, diff and preview worker
crates/ledger-tabular-client/     One-shot query worker process client
crates/ledger-agent-context/      Project context and file access for the agent
crates/ledger-agent-runtime/      Container engine, execution and conversation runtime
crates/ledger-agent-tools/        Host-side agent tools, approvals and orchestration
crates/ledger-settings/           Persisted application settings
crates/ledger-oauth/              OAuth/OIDC transport and account sessions
src/                              React workbench
src-tauri/                        Tauri commands, IPC projection and application assembly
images/base/Dockerfile            Bootstrap toolchain image
.trae/documents/                  ADRs, review notes, specs and design references
```

The authoritative crate membership is the workspace `members` list in `Cargo.toml`; ADR-024 and ADR-029 record the process and storage boundaries.

Documents under `.trae/` are written in Chinese by project convention.
