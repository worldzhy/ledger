# Restore 模板工具种 task 实施计划

## 仓库调研结论

- **task 表真实 schema**（[0005_task_repeatable.sql L10](file:///Users/worldzhy/src/ledger/crates/ledger-db/src/migrations/0005_task_repeatable.sql#L10) + [0007 L85](file:///Users/worldzhy/src/ledger/crates/ledger-db/src/migrations/0007_task_run_merge.sql#L85)）：
  `task_id PK, name, command, network, origin_run_id, analysis_spec (nullable JSON), status TEXT NOT NULL DEFAULT 'exploring', created_at`。
- **Rust 行类型** [TaskRow](file:///Users/worldzhy/src/ledger/crates/ledger-db/src/task.rs#L18) 与 `insert / get / update_status` 函数齐备。
- **`dag::finalize(project_dir, task_id, &DagWriteBack)`**（[dag.rs L43](file:///Users/worldzhy/src/ledger/crates/ledger-workspace/src/dag.rs#L43)）：要求 task.status == `exploring`；会落 analysis_dag 行并把 task 转 `deliverable`。
- **`DatasetRef::Backup { backup_id, sha256 }`** 是合法 deliver source（[dag.rs L177](file:///Users/worldzhy/src/ledger/crates/ledger-workspace/src/dag.rs#L177)）。
- **`ledger_db::backup::list / get`**（[backup.rs](file:///Users/worldzhy/src/ledger/crates/ledger-db/src/backup.rs)）已能读 backup 行：`{ backup_id, parquet_hash, task_run_id: Option, target_table, created_at }`。
- **现有 task_run_start(task_id)**（[data.rs L264](file:///Users/worldzhy/src/ledger/src-tauri/src/data.rs#L264)）从 deliverable task 启动，无需改动。

## 设计

**Restore = 一次 Deliver，用 task 实体承载，但走"模板预填"路径**：

新增一个 Tauri 命令 `restore_create_task(backup_id, connection_id) -> TaskDto`，后端做四件事：
1. `ledger_db::backup::get(pool, backup_id)` 拿 `parquet_hash / target_table / created_at`。
2. 种一条 task 行（status=exploring）：
   - `task_id = format!("restore-{backup_id短12位}")`
   - `name = format!("Restore {} from {}", target_table, created_at)`
   - `command = "restore"`（语义标记，便于列表识别）
   - `network = "disabled"`
   - `origin_run_id = format!("backup:{backup_id}")`
   - `analysis_spec = Some(json!({"kind":"restore","backup_id":backup_id}))`
3. 构造 `DagWriteBack { source: DatasetRef::Backup{backup_id, sha256: parquet_hash}, connection_id, target_table, plan: DeliverPlan{ strategy: UpsertAndDeleteNotListed, ... 默认字段 } }`。
4. 调 `dag::finalize(project_dir, &task_id, &dag)` → task 转 deliverable + analysis_dag 行落库。

返回 task_id，前端随后调现有 `task_run_start(task_id)` 走 preview/gate 全链路。**不新增 execute 路径，不绕过审批。**

## 文件与模块

- [src-tauri/src/data.rs](file:///Users/worldzhy/src/ledger/src-tauri/src/data.rs):
  - 新增 `#[tauri::command] async fn restore_create_task(backup_id: String, connection_id: String) -> CommandResult<TaskDto>`。
  - 复用现有 task 落库 + `dag::finalize` 调用骨架（与 task.finalize 工具同款）。
- [src-tauri/src/lib.rs](file:///Users/worldzhy/src/ledger/src-tauri/src/lib.rs): 注册 `restore_create_task`。
- [src/lib/api.ts](file:///Users/worldzhy/src/ledger/src/lib/api.ts): 暴露 `api.restoreCreateTask(backupId, connectionId)`。
- **前端列表页延后**：本计划只交付"后端模板工具 + task 落库"。前端 restore 列表页留给下一步（依赖此命令先跑通）。

## 实施步骤（依赖序）

1. 看 `DeliverPlan` 全字段（[ledger-types](file:///Users/worldzhy/src/ledger/crates/ledger-types)），确认 `UpsertAndDeleteNotListed` 变体需要哪些必填字段（如 primary_key / batch_size），按最小可用填默认值。
2. 在 [data.rs](file:///Users/worldzhy/src/ledger/src-tauri/src/data.rs) 实现 `restore_create_task`：backup 行读取 → task 行插入 → DagWriteBack 构造 → `dag::finalize`。返回 TaskDto（若无 TaskDto，复用 TaskRunDto 或新增最小 RestoreTaskDto 仅含 task_id + status）。
3. 在 [lib.rs](file:///Users/worldzhy/src/ledger/src-tauri/src/lib.rs) 注册命令。
4. 新增单元测试（在 ledger-workspace 或 src-tauri 集成测试位置）：mock/种一个 backup 行，调 restore_create_task，断言：
   - task 行存在且 status=deliverable；
   - analysis_dag 行存在且 `dag_schema.source.kind == "backup"`、`plan.strategy == "upsertAndDeleteNotListed"`；
   - target_table 透传正确。
5. 跑 `cargo test --workspace`。
6. 重新生成 bindings（`LEDGER_EXPORT_BINDINGS=1 cargo test -p ledger bindings`）。
7. `npx tsc --noEmit` + `npx vitest run`。

## 依赖与注意事项

- **backup 行没存 connection_id**：命令必须由参数传入，前端将来让用户选。本步不假设。
- **task_id 冲突**：`restore-<backup_id短hash>` 基于 backup_id 内容，同一 backup 重复调用会撞 PK。处理：先 `ledger_db::get_task` 查存在则返回现成 task_id（幂等），否则插入。
- **`dag::finalize` 要求 task.status==exploring**：种 task 时显式写 `status="exploring"`（不走默认值，避免依赖 DB 默认）。
- **DeliverPlan 默认值**：若 `UpsertAndDeleteNotListed` 需要 primary_key，而 backup blob schema 里未必有，先允许 None（dry-run 阶段由 connector 报错，用户再调整）。

## 验证

- `cargo test --workspace` 全绿。
- 新增 restore_create_task 单元测试覆盖上述 3 条断言。
- `npx tsc --noEmit` 干净。
- `npx vitest run` 全绿。

## 风险

- **DeliverPlan 字段复杂度超预期**：若 UpsertAndDeleteNotListed 必填字段多，本步可能膨胀到"需要 schema 探测"。缓解：先按最小字段通过 finalize 校验，真实 dry-run 留给后续 task_run_start 阶段。
- **task_id 命名撞现有 task**：用 `restore-` 前缀明确命名空间，与 agent 产的 task 区分。
