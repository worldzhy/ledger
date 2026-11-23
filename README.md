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
and run records. Decisions are recorded as ADRs under
`.trae/documents/decisions/`. Open questions are tracked in
`.trae/documents/backlog.md`.

## Decision summary

| Area | Decision |
| --- | --- |
| Platform | macOS first, Tauri desktop application |
| Execution | Arbitrary code inside a container, shell as a first-class tool |
| Sandbox | Workspace is the only mount, no fallback to host execution |
| Container engines | Podman and Docker Desktop |
| Runtime supply | Reuse the host engine, no bundled runtime |
| Base image | Bootstrap toolchain only, dependencies installed per project |
| Autonomy | Standard mode, snapshots, budget limits, approvals outside the container |
| External access | Mediated by host-side tools, not free network from generated code |
| Dependency graph | Read-only view derived from runtime observation |
| Data channel | Large objects move as file paths, never through IPC |
| Type source | Defined once in Rust, generates TypeScript and JSON Schema |
| Verification | Reconciliation and conservation checks as a first-class capability |

## Repository layout

```
crates/ledger-core/          Domain types and the TypeScript/JSON Schema exporter
crates/ledger-engine/        Engine probing, image bootstrap, self-check, execution
src/                         React workbench
src-tauri/                   Tauri command layer and persisted configuration
images/base/Dockerfile       Bootstrap toolchain image
.trae/documents/             Architecture decision records and backlog
```

Documents under `.trae/` are written in Chinese by project convention.
