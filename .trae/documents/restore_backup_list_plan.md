# Restore 前端选 backup 列表入口 实施计划

## 仓库调研结论

- **后端已就绪**：
  - `DataSetRef::Backup { backup_id, sha256 }` 变体存在（[extraction.rs L105](file:///Users/worldzhy/src/ledger/crates/ledger-types/src/data/types/extraction.rs#L105)），且 `validate_source` 明确放行（[dag.rs L177](file:///Users/worldzhy/src/ledger/crates/ledger-workspace/src/dag.rs#L177)）。
  - `backup` 表已落地（migration 0006），CRUD 完备：`ledger_db::backup::list(pool, limit)` 返回 `Vec<BackupRow>`（newest-first），字段 `backup_id / parquet_hash / task_run_id: Option<String> / target_table / created_at`（[backup.rs L80](file:///Users/worldzhy/src/ledger/crates/ledger-db/src/backup.rs#L80)）。
  - parquet blob 读取路径对 Backup source 已打通（[resolve.rs L142](file:///Users/worldzhy/src/ledger/crates/ledger-parquet-catalog/src/resolve.rs#L142)）。
- **缺失**：
  - Tauri 层无命令暴露 backup 行给前端；
  - 现有 `task_run_start(task_id)` key off task_id + frozen DAG，restore 没有 task；
  - 前端无 deliver/restore 入口页（最近模板是刚建的 pending-tasks-page）。
- **当前缺口**：`backup.task_run_id` 恒为 NULL（backlog #4.3 `attach_run` 未接），列表里"来源 task_run"列先显示 `—`，待 #4.3 修复后自然回填。不阻断本计划。

## 设计决策

**Restore = 一次 Deliver，输入 = backup blob。不建 RestoreTask 实体、不种 task 行。**

新增一个 Tauri 命令 `restore_start(backup_id)`，内部：
1. 读 `BackupRow`；
2. 构造 `DagWriteBack { source: DataSetRef::Backup{backup_id, sha256}, connection_id: backup 原 write 的 connection? ——但 backup 行没存 connection_id！见风险} `；

**风险点**：backup 表无 `connection_id` 列，restore 不知道写回哪个连接。backlog #5 说"推荐写策略 `UpsertAndDeleteNotListed`"，但没说 connection 哪来。

**澄清前的最小可行假设**：restore 把 backup blob 写回 **同一个 target_table**，但 connection 必须由前端让用户选（连接是用户的事）。本计划范围控制为：
- **后端**: `backup_list` 命令（只读列表）；`restore_start(backup_id, connection_id)` 命令（构造 DagWriteBack + 走 preview/gate/execute，task_id=None）。
- **前端**: 新建 restore 列表页 + "恢复到连接 X" 交互（复用现有连接选择 UI，若无可先硬编码第一个可用 connection，留 TODO）。

## 文件与模块

- [crates/ledger-db/src/backup.rs](file:///Users/worldzhy/src/ledger/crates/ledger-db/src/backup.rs): 不动（CRUD 已齐）。
- [src-tauri/src/data.rs](file:///Users/worldzhy/src/ledger/src-tauri/src/data.rs):
  - 新增 `BackupRowDto`（specta，`From<BackupRow>`）。
  - 新增 `#[tauri::command] async fn backup_list() -> CommandResult<Vec<BackupRowDto>>`。
  - 新增 `#[tauri::command] async fn restore_start(backup_id, connection_id) -> CommandResult<TaskRunDto>`：复用 task_run_start 的"插 running 行 + 调 dag::preview_write_back / execute_write_back"骨架，但 DagWriteBack 由 backup 行现场构造。
- [src-tauri/src/lib.rs](file:///Users/worldzhy/src/ledger/src-tauri/src/lib.rs): 注册两个新命令。
- [src/lib/api.ts](file:///Users/worldzhy/src/ledger/src/lib/api.ts): 暴露 `api.backupList()` / `api.restoreStart(backupId, connectionId)`。
- [src/features/restore/restore-page.tsx](file:///Users/worldzhy/src/ledger/src/features/restore/restore-page.tsx) (新建): 列表展示 backup 行（时间 / 来源 task_run / 目标表），每行一个"恢复"按钮 → 弹连接选择 → 调 `restoreStart`。
- [src/main.tsx 或路由](file:///Users/worldzhy/src/ledger/src): 挂上新页面入口（参照 pending-tasks-page 的挂载方式）。
- [src/lib/i18n/](file:///Users/worldzhy/src/ledger/src/lib/i18n): 加 `restore` 命名空间文案。

## 实施步骤（依赖序）

1. `BackupRowDto` + `backup_list` 命令 + 注册（纯只读，先跑通列表）。
2. `restore_start` 命令：现场构造 DagWriteBack(source=Backup, target_table=backup.target_table, plan=UpsertAndDeleteNotListed)，插 running task_run 行（task_id=None），调 `dag::preview_write_back` 拿到 SecondGateOutcome，返回 TaskRunDto。**第一阶段只做到 preview，不自动 execute**——与 deliver 现有"审批卡"语义一致：preview 落 awaiting_confirmation，用户在审批页确认。
3. 重新生成 bindings（`LEDGER_EXPORT_BINDINGS=1 cargo test -p ledger bindings`）。
4. 前端 restore 列表页 + "恢复"按钮 + 连接选择（最小可用：暂用项目默认连接或第一个 sqlite/pg 连接）。
5. 挂路由 + i18n。
6. 验证。

## 依赖与注意事项

- `task_run.task_id` 是 nullable（migration 0007），restore 行填 None 合法。
- `phase` 字段填 `"deliverable"` 与 deliver 行一致（复用同一审批页枚举）。
- `DagWriteBack` 需要 `connection_id` + `target_table` + `plan`。connection_id 来自参数；target_table 来自 backup 行；plan 用 `UpsertAndDeleteNotListed`（backlog 指定）。
- **backup 行没存 source connection_id**：restore 假设用户知道要写回哪个连接。若未来要"一键恢复原连接"，需给 backup 表加列——不在本范围。

## 验证

- `cargo test --workspace` 全绿。
- 新增单元测试：`restore_start` 的 DagWriteBack 构造逻辑（source=Backup、plan=UpsertAndDeleteNotListed、target_table 透传）。
- `npx tsc --noEmit` 干净。
- `npx vitest run` 全绿。
- 手测（可选）：在示例项目种一个 backup 行，打开 restore 页能看到列表，点恢复能落 running task_run 行。

## 风险

- **restore 直接写生产库**：本计划故意只到 preview/awaiting_confirmation，让现有审批页承担二次确认，不绕过第二道门。
- **connection 选择 UI 工作量膨胀**：若现有连接选择组件找不到，本计划允许第一版硬编码项目默认连接，留 TODO 注释。
- **backup 行 task_run_id 为空**：列表列先显示 `—`，#4.3 后续修复时自动出现。
