# Task 模型对齐 — 实施任务队列

> **2026-12-01 现状快照**（已按代码核实，未逐条改 Status；剩余项见末尾）
>
> - Task 1 已完成：生产代码零 `RepeatableTask`/`run_task`/`list_tasks`/`save_task`/`delete_task` 旧链命中；本轮删除了孤儿产物 `schemas/RepeatableTask.json`。
> - Task 2 部分完成：`create_task` / `list_tasks` / `update_task_status` / `delete_task` 已在 [commands.rs](../../../../src-tauri/src/commands.rs)，`list_task_runs_by_task` 已在 [data.rs](../../../../src-tauri/src/data.rs)；**通用 `update_task_run_status` 未实现**，只补了 `task_run_cancel`（仅取消 `awaiting_confirmation`）。
> - Task 3 / Task 5 已完成：`task-create-card.tsx`、`tasks-card.tsx` 已接 `listTasks` / `createTask` / `updateTaskStatus` / `deleteTask`。
> - Task 6 语义已变：`PendingTasksPage` 已删除；deliverable 审批改为任务列表内联 `TaskApprovalPanel`（预览 / 执行 / 放弃），不再回对话流。
> - 执行器侧已完成：多节点 DAG（extract → transform → load）、`task_run_preview` 复用上游产物、`task_run_start` 从 `dag_state` 续跑。
> - P2 能力项已完成：Python transform（`python3 -c` 子进程 + env 注入输入输出路径）、MCP extract（`ConnectorSource::Mcp { connectionId, tool, arguments }` 走 schema-on-read：工具参数随请求下发，列由返回行推断并写入批次）。
> - 剩余：Stepwise 入口、多 load 节点、通用 `update_task_run_status`、Task 7 全量验证 / Task 8 独立评审。

## 依赖顺序：后端先行（前端依赖命令契约），再前端，最后验证。

## Task 1: 删除旧 RepeatableTask 执行链（FR-1，AC-1）
- Status: pending
- Priority: high
- 范围：
  - [commands.rs](file:///Users/worldzhy/src/ledger/src-tauri/src/commands.rs)：移除 `run_task`/`list_tasks`/`save_task`/`delete_task` 四个命令及 lib.rs 注册
  - [ledger-app/src/run.rs](file:///Users/worldzhy/src/ledger/crates/ledger-app/src/run.rs)：移除 `RunTrigger::Task` 分支、`load_task`、PreparedStart 的 RepeatableTask 字段
  - [ledger-workspace/src/workbench/tasks.rs](file:///Users/worldzhy/src/ledger/crates/ledger-workspace/src/workbench/tasks.rs)：整模块删除（workbench/mod.rs 移除导出）
  - [ledger-types/src/types.rs](file:///Users/worldzhy/src/ledger/crates/ledger-types/src/types.rs)：删除 `RepeatableTask` 结构体
  - 适配引用：analysis/register.rs（register_from_run / script_hash 的 &RepeatableTask 参数）、dag.rs、finalize.rs
- Test Requirements:
  - TR-1.1 `rule`: `cargo check` 通过，无 RepeatableTask 未解析引用
  - TR-1.2 `rule`: `rg "RepeatableTask|run_task|list_tasks|save_task|delete_task" src crates src-tauri -g '!**/tests/**' -g '!**/.trae/**'` 生产代码零命中（AC-1）
- Completion Evidence: 待补

## Task 2: 新增后端命令（FR-2/5/6，AC-2/3/6）
- Status: pending
- Priority: high
- 范围（src-tauri/src/commands.rs 或 data.rs）：
  - `create_task(name: String, session_id: String) -> TaskRow`：insert_task（status=exploring，command=""、network="disabled"、origin_run_id=""、analysis_spec JSON 存 {"sessionId","template"}）
  - `list_tasks() -> Vec<TaskRow>`：改用 `ledger_db::list_tasks`（不再经 row_to_repeatable）
  - `update_task_status(task_id, target)`：exploring→deliverable→archived 合法流转，非法拒绝
  - `delete_task(task_id)`：改用 `ledger_db::delete_task`
  - `list_task_runs_by_task(task_id) -> Vec<TaskRunRow>`
  - `update_task_run_status(task_run_id, status, error?)`
- Test Requirements:
  - TR-2.1 `rule`: Rust 单元测试覆盖 exploring→deliverable、deliverable→archived、非法跳转拒绝三例（AC-3）
  - TR-2.2 `rule`: `cargo check` + `cargo test ledger-db` 现有测试不回归
- Completion Evidence: 待补

## Task 3: 前端左栏新建 Task + 引导卡片（FR-3，AC-2）
- Status: pending
- Priority: high
- 范围：
  - sidebar tasks tab 顶部加「新建 Task」按钮
  - 点击 → `api.createSession()` → setSessionId（新会话）→ AI 侧在新会话输出引导卡片（前端注入一条"请引导用户创建 task"的 turn，或前端直接渲染引导卡片组件，不走 agent）
  - 新建 `task-create-card.tsx`：模板选择（execute/restore）+ 目标输入框 + 提交 → `api.createTask(name, sessionId)`
  - 提交后 task 出现在左栏列表顶部
- Test Requirements:
  - TR-3.1 `rule`: 组件测试断言按钮点击 → createSession 被调 → 引导卡片渲染 → 提交 → api.createTask 被调（AC-2）
- Completion Evidence: 待补

## Task 4: composer slash 清理 + restore 模板卡片内（FR-3b/3c，AC-2b）
- Status: pending
- Priority: high
- 范围：
  - [composer.tsx](file:///Users/worldzhy/src/ledger/src/features/conversation/composer.tsx)：builtinCommands 移除 create-task / restore-backup，仅留 create-skill
  - task-create-card.tsx 内：选 restore 模板 → 内联展开 backup picker（复用 RestoreCard 的 useBackupRestore + row 列表逻辑）→ 选定 → `api.restoreCreateTask(...)`
- Test Requirements:
  - TR-4.1 `rule`: composer 测试断言 builtinCommands 仅剩 create-skill；卡片测试断言 restore 模板选中 → picker 展开 → restoreCreateTask 被调（AC-2b）
- Completion Evidence: 待补

## Task 5: tasks-card 重写 + session 绑定（FR-4/3d，AC-2c）
- Status: pending
- Priority: high
- 范围：
  - [tasks-card.tsx](file:///Users/worldzhy/src/ledger/src/features/run/tasks-card.tsx)：改用 `api.listTasks()`（返回 TaskRow）；列表显示 name + status 徽标（exploring/deliverable/archived）+ created_at
  - 每条：点击 → 从 task.analysis_spec 读 sessionId → `api.loadSession(sessionId)` 切会话；归档按钮（update_task_status→archived）；删除按钮
  - 移除旧 `+` 占位按钮 `onRun({} as RepeatableTask)`
- Test Requirements:
  - TR-5.1 `rule`: 组件测试断言点击列表项 → loadSession 被以绑定 session_id 调用（AC-2c）；归档/删除按钮调对应 api
- Completion Evidence: 待补

## Task 6: deliverable 双闸门回对话流 + 删 PendingTasksPage（FR-7，AC-4）
- Status: pending
- Priority: high
- 范围：
  - [approval-card.tsx](file:///Users/worldzhy/src/ledger/src/features/conversation/approval-card.tsx)：扩展支持 write-back 类型（预览 DAG write-back 内容 + 执行/放弃按钮）
  - 后端：task_run_start 产生 awaiting_confirmation 行后，向当前 session 发一条带 write-back approval 的事件（或前端轮询该 task 的 task_run，发现 awaiting_confirmation 即渲染卡片）
  - 删除 [pending-tasks-page.tsx](file:///Users/worldzhy/src/ledger/src/features/pending-tasks/pending-tasks-page.tsx) + i18n `pendingTasks.*` 字典项（en/zh）
  - 执行按钮 → `api.updateTaskRunStatus(taskRunId, "completed")`；放弃 → "failed"
- Test Requirements:
  - TR-6.1 `rule`: 组件测试断言 awaiting_confirmation run → 对话流内出现确认卡片 → 执行按钮调 updateTaskRunStatus
  - TR-6.2 `rule`: grep 全仓无 PendingTasksPage / pendingTasks 引用（AC-4）
- Completion Evidence: 待补

## Task 7: 全量验证（NFR-1/2/3，AC-5）
- Status: pending
- Priority: high
- 范围：
  - `npm run types:generate` + `types:check`（NFR-2）
  - `npm run vitest` 全绿
  - `cargo check --all-targets` + `cargo test`（NFR-1）
  - grep 零残留复核（NFR-3）
  - `npm run lint`（改动文件）
- Test Requirements:
  - TR-7.1 `rule`: 以上命令全绿
- Completion Evidence: 待补

## Task 8: 独立 Review（AC-5 rubric）
- Status: pending
- Priority: medium
- 范围：派独立复核 agent 对照 spec AC-1..AC-5 逐条验证
- Completion Evidence: 待补
