# Spec: task 状态机 + DAG 执行器（方案 B）

> **状态：已被取代（2026-12-01）。** 本文件的「单步写回 / analysis_dag 行存 JSON」形态是早期方案；实际落地的是 ADR-028 的多节点 DAG（`task.dag` 存 `TaskGraph`，extract → transform → load 拓扑执行，`task_run.dag_state` 记录进度与节点输出）。保留此文件仅作历史参考。

- 状态：approved（待实施）
- 日期：2026-12-01
- 前置：dev 分支 5 个 commit（`1cfbbe4` / `71c500c` / `aff89ff` / `9ff5006` / `f981791`）待推送 origin/dev

## 背景

当前 agent `data.deliver` 工具链路（prepare → 弹卡 → dry_run → 审批 → execute）是旧模型：把"写回"当成 agent 直接调的工具。

用户拍板的新模型：

- task 有两个时期：exploring（agent 自主 dry run 试 DAG）→ deliverable（DAG 定稿，对定稿 DAG 的整套执行）
- deliverable 期的 task_run = 对定稿 DAG 的完整执行（最后一步写回目标表），**不是 agent 调的工具**
- dry_run 不是 deliver 的 mode——它就是探索期本身

## 已拍板决策（不可推翻，除非用户重新拍板）

| # | 决策 | 结论 |
|---|------|------|
| 方案 | **B**：直接开发新模型，废弃旧 agent deliver 链路 | 不做中间态 |
| D1 | DAG 定义形态 | **A**：analysis_dag 行存 JSON 定义（单步写回：source + connection + target_table + plan） |
| D2 | 探索期产物转 deliverable | **A**：agent 调新工具 `task.finalize` 触发状态迁移 + DAG 定稿 |
| D3 | deliverable 期写回目标 | **A**：DAG 定义里硬编码目标 connection + target_table；用户只编辑映射细节 |
| 前置 | task 表统一 | **A**：废弃 `.ledger/tasks.json` 路径，task 统一落 `ledger.db` task 表（当前 tasks.rs 已经写 task 表，只需清理 JSON 残留） |

## 实施范围（9 项 todo）

1. **task.finalize agent 工具**：exploring → deliverable 状态迁移 + analysis_dag 定稿（落 DAG JSON 定义到 `analysis_dag.dag_schema`）
2. **DAG 定义类型**（ledger-types）：单步写回 `{ source: DataSetRef, connection_id, target_table, plan: DeliverPlan }`
3. **DAG 执行器**（ledger-workspace）：从 analysis_dag 读 DAG → 跑最后一步写回（复用现有 connector deliver 能力）
4. **Tauri 命令 `task_run_start`**：用户在审批页点"执行"→ 启动 deliverable 期 task_run（status=running）→ 跑 DAG → 写回 → 更新 completed/failed
5. **Tauri 命令 `task_run_preview`**：用户在审批卡编辑 plan/rerun → 假跑最后一步（不真写）→ 得 RowImpact（替代现有 `data_deliver_dry_run_rerun`）
6. **废弃 agent `data.deliver` 工具**：从 [tools/mod.rs L218](file:///Users/worldzhy/src/ledger/crates/ledger-agent-tools/src/tools/mod.rs#L218) 移除注册；删除 [deliver.rs](file:///Users/worldzhy/src/ledger/crates/ledger-agent-tools/src/tools/business/orchestration/deliver.rs)
7. **清理 ApprovalRequest 的 deliver_* 字段**：deliver_plan / deliver_source / deliver_task_run_id 三个字段从 [tools.rs L112](file:///Users/worldzhy/src/ledger/crates/ledger-types/src/tools.rs#L112) 移除（deliver 不再走 agent 审批闸门）
8. **前端**：待审批 task_run 独立页（Tauri 命令 `task_run_list_pending` 读 `phase=deliverable & status=awaiting_confirmation`）；废弃对话流内审批卡的 agent 推送路径
9. **清理 Tauri 旧命令**：`data_deliver_dry_run_rerun` / `data_deliver_approve` 改名或合并到 task_run_* 命名空间

## 关键代码锚点

- task 状态机 CRUD：[ledger-db/src/task.rs L97](file:///Users/worldzhy/src/ledger/crates/ledger-db/src/task.rs#L97)（`update_status` 已有，无调用方）
- task 写入路径：[ledger-workspace/src/workbench/tasks.rs L181](file:///Users/worldzhy/src/ledger/crates/ledger-workspace/src/workbench/tasks.rs#L181)（status 硬编码 "exploring"）
- analysis_dag CRUD：[ledger-db/src/analysis_dag.rs](file:///Users/worldzhy/src/ledger/crates/ledger-db/src/analysis_dag.rs)
- task_run CRUD：[ledger-db/src/task_run.rs](file:///Users/worldzhy/src/ledger/crates/ledger-db/src/task_run.rs)
- 旧 agent deliver 工具：[ledger-agent-tools/src/tools/business/orchestration/deliver.rs](file:///Users/worldzhy/src/ledger/crates/ledger-agent-tools/src/tools/business/orchestration/deliver.rs)
- 旧 Tauri 命令：[src-tauri/src/data.rs L198-L295](file:///Users/worldzhy/src/ledger/src-tauri/src/data.rs#L198-L295)
- connector deliver 能力（DAG 执行器复用）：[ledger-workspace/src/deliver.rs](file:///Users/worldzhy/src/ledger/crates/ledger-workspace/src/deliver.rs)
- 前端审批卡：[src/features/conversation/deliver-approval-section.tsx](file:///Users/worldzhy/src/ledger/src/features/conversation/deliver-approval-section.tsx)

## 验收标准

- `cargo test --workspace` 全绿
- `npm run types:generate` 后 `npx vitest run` 全绿
- agent 工具集 `chat_tools()` 输出中不再包含 `data.deliver`
- 新建 task（task.create）默认 status=exploring；task.finalize 后 status=deliverable 且 analysis_dag 行存在
- Tauri 命令 `task_run_start` 能从 deliverable task 启动一次完整执行并落 task_run 行

## 不在范围内

- 多步 DAG（当前只支持单步写回）
- task_run 审批撤销通道（backlog #8，启用条件未到）
- 四项预算 / 工具并发（backlog #2/#3，暂缓）
