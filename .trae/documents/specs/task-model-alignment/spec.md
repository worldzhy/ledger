# Task 模型对齐 ADR-028 — 全链路迁移

## Overview
- **Summary**: 把应用层从旧 `RepeatableTask`（冻结可重复模板）模型整体迁移到 ADR-028 定稿的新 `task`（exploring/deliverable/archived）+ `task_run`（per-execution）模型；删除旧执行链，打通「对话内创建 task → exploring 探索 → DAG 定稿 → deliverable 真跑 + 双闸门 → archived」全生命周期。
- **Purpose**: 消除当前两套执行链并存（旧 `run_task`/`list_tasks`/`delete_task` 走 `RepeatableTask` DTO vs 新 `task_run_start` 直连 `ledger-db::task_run`）的架构分裂；让 UI 与 ADR-028 定稿语义一致。
- **Target Users**: ledger 桌面端用户（数据工程师/分析师）。

## Goals
- G1: 旧 `RepeatableTask` 执行链（命令 + 服务层 DTO + 前端 tasks-card）全部删除，唯一执行路径是 `task_run_start` / `task_run_list_pending` 所在的新链。
- G2: 任务创建 = 对话内 `/newtask` slash（写一句话目标描述），落成 `exploring` 态 `task` 行。
- G3: task 三态（exploring/deliverable/archived）在左栏任务列表可见、可流转，服务层接通 `update_task_status`。
- G4: 全生命周期贯通：exploring 探索期 dry-run → 用户定稿 DAG（`analysis_dag` 行）→ task 转 deliverable → deliverable 期双闸门（awaiting_confirmation）→ completed/failed → 用户归档。

## Non-Goals
- NG1: 不做「克隆派生（derived_from_task_id）」血缘链的 UI（ADR-028 已定移除自引用列，本期不建）。
- NG2（batch-1）: 不做 DB schema 变更——batch-1 纯服务层 + 前端，沿用已落地的 `task`/`task_run`/`analysis_dag` 表。**batch-2 解禁**（见 FR-7）：新增 `task_run.dag_state` JSON 列以承载分步暂停状态。
- NG3（batch-1）: 不重做 DAG 物理定义。**batch-2 解禁**（见 FR-7）：`task` 表新增 `dag` JSON 列存定稿 `{nodes, edges}` 多节点图；删除 `analysis_dag` 整表；定义 extract/transform/load 三类节点契约。
- NG4: 不动 restore 链路（`/restore` slash + `restoreCreateTask` 已独立成 task 的业务标签，本期仅保证它落成 `task` 行而非旧实体）。

## Background & Context
- **ADR-028**（2026-11-29 定稿，2026-12-01 状态机修订）：task = 执行单位 + 会话窗口；「可重复执行」由同一 task 内反复发起新 `task_run` 实现，**不产生 repeatable task 实体**。代码里的 `RepeatableTask` 是待重构旧概念。
- **DB 层已就绪**（ADR-029）：[task.rs](file:///Users/worldzhy/src/ledger/crates/ledger-db/src/task.rs)（insert/get/list/update_status/delete）、[task_run.rs](file:///Users/worldzhy/src/ledger/crates/ledger-db/src/task_run.rs)（insert/get/list_by_phase/update_status/update_approval/update_review）、[analysis_dag.rs](file:///Users/worldzhy/src/ledger/crates/ledger-db/src/analysis_dag.rs)（insert/get/list_by_task）CRUD 完备。
- **新链已存在**：[data.rs:229-416](file:///Users/worldzhy/src/ledger/src-tauri/src/data.rs) 的 `task_run_list_pending` / `task_run_start` 直连 `ledger-db::task_run` + DAG 执行器，不经过 `RepeatableTask`。
- **旧链并存**：[commands.rs](file:///Users/worldzhy/src/ledger/src-tauri/src/commands.rs) `run_task`(L256)/`list_tasks`(L385)/`save_task`(L473)/`delete_task`(L504) 仍吐 `RepeatableTask` DTO；[workbench/tasks.rs](file:///Users/worldzhy/src/ledger/crates/ledger-workspace/src/workbench/tasks.rs) 的 `row_to_repeatable` 把新 `task` 行包装回旧结构；前端 [tasks-card.tsx](file:///Users/worldzhy/src/ledger/src/features/run/tasks-card.tsx) 消费 `listTasks`/`deleteTask`。
- **已落地但无人调用的空洞**：`update_task_status`、`get_task`（单查）、`list_task_runs_by_task_id`（按 task 列 run）、「从 conversation 创建 task」命令。
- **上一里程碑已完成**（commit `13289c6`）：删除冻结入口 SaveTaskForm；`saveTask` 前端 api 绑定已删（Rust 命令 `save_task` 仍在）。

## Functional Requirements
- **FR-1**: 删除旧执行链——移除 `run_task` / `list_tasks` / `save_task` / `delete_task` / `retry_analysis` 五个 Tauri 命令及 lib.rs 注册；`ledger-app::run.rs` 移除 `RunTrigger::Task` 与 `RunTrigger::AnalysisRetry` 两个变体、`load_task`、`resolve_retry`、`register(...)` 辅助函数、`PreparedStart.task` 字段；`ledger-workspace::workbench::tasks.rs` 整模块删除；`RepeatableTask` 类型及全部引用（analysis/register.rs 的 `register_from_run`、AnalysisRecord 体系、dag.rs、finalize.rs 适配）。**不区分 analysis 与 deliver 概念（用户拍板 2026-12-01）**：一次 task run = 执行一次 DAG，analysis/deliver 的旧区分废弃；agent 手动执行容器命令的 `RunService::execute(request)` 路径独立保留（不依赖 RepeatableTask）。
- **FR-2**: 新增 `create_task` Tauri 命令——入参 `name`（一句话目标描述），落 `task` 行（status=exploring, command/network/origin_run_id 按 A1 占位），返回 `TaskRow` DTO。
- **FR-3**: 创建入口在左栏——tasks tab 顶部常驻**唯一**「新建 Task」按钮（restore 不再有独立入口，模板选择在引导卡片内完成）；点击后前端先 `createSession` 新建一个会话并切到该会话，再由 AI 在新会话中输出一张「创建 task 引导卡片」（in-flow card，复用 ApprovalCard/RestoreCard 同构的消息内卡片形态）；卡片内列出业务模板选项（至少 execute / restore 两类，对应 ADR-028 业务标签目录），用户选模板 + 输入一句话目标 → 提交 → 调 `create_task`，落 task 行（status=exploring，业务标签记入 task）并与当前 session 绑定。**不经 composer slash**（用户拍板 2026-12-01）。
- **FR-3b**: composer slash 清理——移除 `builtin:create-task`（填充 draft 的旧行为）与 `builtin:restore-backup`（打开 RestoreCard 的旧行为）两个内置命令；`builtin:create-skill` 保留。RestoreCard 组件保留，作为 restore 模板选定后在引导卡片内复用其 backup picker 逻辑（连接 override + 还原点列表）。
- **FR-3c**: restore 模板在引导卡片内完成——用户在引导卡片选 restore 模板后，卡片内联展开 backup picker（复用 RestoreCard 的 row 列表 + 连接 override 逻辑），选定还原点 → 提交 → `restoreCreateTask` 落成 task 行。左栏不再有 restore 独立入口。
- **FR-3d**: task ↔ session 绑定——task 行记录 `session_id`（创建 task 时把当前会话 id 写入）；左栏任务列表点击某 task → `loadSession(session_id)` 切到该 task 对应的会话窗口。DB schema 本期冻结（NG2）：`session_id` 复用现有 `analysis_spec` JSON 列存（`{"sessionId": "...", "template": "restore"}`），或在应用层维护 task_id↔session_id 内存映射，具体实现 Plan 期定。
- **FR-4**: 任务列表改造——左栏 tasks tab 从旧 `RepeatableTask` 列表换成新 `task` 列表：显示 name + status 徽标（exploring/deliverable/archived）+ created_at；每条可「打开会话」、可「归档」（exploring/deliverable → archived）、可「删除」。tasks tab 头部的旧 `+` 占位按钮（`onRun({} as RepeatableTask)`）随本改造移除。
- **FR-5**: 状态机贯通——新增 `update_task_status` Tauri 命令（exploring→deliverable→archived 合法流转，非法跳转拒绝）；DAG 定稿时自动把 task 从 exploring 推到 deliverable。
- **FR-6**: task_run 按 task 可视——新增 `list_task_runs_by_task` 命令；任务详情（会话窗口或右栏）能列出该 task 的 exploring/deliverable run 历史与当前状态。
- **FR-7**: DAG 图执行器 + 分步/整体双模式（用户拍板 2026-12-01）——DAG 是 task 的图形化表示，定稿产物为 `{"nodes":[...],"edges":[...]}` 的多节点图（非单次 write-back）。
  - **节点类型（D1）**：三类，一个 DAG 中可含多个同类节点——`extract`（抽取）、`transform`（转换：逻辑处理 / script / sql）、`load`（装载：write customer system / report）。
  - **双模式（D2）**：①「整体执行」= 按拓扑序跑完整个 DAG；②「分步执行」= 每执行完一个节点就暂停，等用户点「下一步」再推进，一次只跑一个节点。
  - **暂停状态持久化（D3）**：`task_run` 行新增 `dag_state` JSON 列，承载当前节点索引 + 已完成节点列表 + 暂停原因；不新建 step 子表。
  - **DAG 定稿落库（用户拍板 2026-12-01）**：**一个 task 只有一个稳态 DAG**——exploring 期会话内 AI 产出的多个候选 DAG 只存在于内存/会话（临时态，不落库）；用户必须选定唯一一个，写入 `task.dag` JSON 列（存 `{nodes, edges}`）；选定后 task 才从 exploring 推到 deliverable。**`analysis_dag` 独立表整表删除**（含 `analysis_dag.rs` 模块、`task_run.source_dag_id` FK、`reference` 表里 `source_type='analysis_dag'` 的语义）——DAG 蓝图归 `task.dag`，DAG 执行产出的 parquet 批次仍由现有 `extraction`/`parquet`/`reference` 溯源。
  - **本期范围（D4）**：三类节点全实现（extract / transform / load 的真实执行路径），非 stub。
    - `extract`：复用各连接器的 extract 能力 + MCP 抽取（读源系统出 parquet）。
    - `transform`：执行 Agent 生成的 python 脚本（真实容器执行）；sql 节点对 sqlite 真实执行。
    - `load`：connector write-back（写客户系统）+ report（真实导出报表文件）。
  - **不切分（用户拍板 2026-12-01）**：图 schema + 三节点全真实执行 + React Flow 图面板 + 分步/整体双模式一次性做，不分 2a/2b。
  - **DAG 操作面板（用户拍板 2026-12-01）**：右栏已有 dag tab 占位（[inspector-panel.tsx:123](file:///Users/worldzhy/src/ledger/src/features/inspector/inspector-panel.tsx#L123)、[conversation-view.tsx:154](file:///Users/worldzhy/src/ledger/src/features/conversation/conversation-view.tsx#L154)），本期填充为完整操作面板（P1–P4）：
    - P1 图可视化：React Flow 渲染 `nodes/edges`，节点框标状态（未跑/运行中/完成/失败/暂停）。
    - P2 执行控制：整体执行 / 分步执行（下一步）/ 暂停 / 中止按钮。
    - P3 节点详情：点节点显示配置（extract 源 / transform 脚本 / load 目标）与产物。
    - P4 暂停状态：展示当前 task_run 的 `dag_state`（停在哪个节点、已完成哪些）。
  - **取消旧的「写入前暂停」语义**：分步模式下每个节点完成即停，不再特指写入节点前停；写入类节点的预览仍在节点执行时产生，但暂停点 = 节点边界。
  - **不再使用独立 PendingTasksPage**（用户拍板 2026-12-01）：删除 [pending-tasks-page.tsx](file:///Users/worldzhy/src/ledger/src/features/pending-tasks/pending-tasks-page.tsx) 与对应 i18n `pendingTasks.*` 字典项（已在 batch-1 删除，留证）。

## Non-Functional Requirements
- **NFR-1**: 关键路径行为覆盖——`task_run_start` / `update_task_status` / `create_task` 的改动必须同 PR 带行为级测试（Rust 集成测试或前端组件测试），延续现有 task.rs/task_run.rs 测试风格。
- **NFR-2**: 契约一致性——Rust DTO 变更后必须 `npm run types:generate` + `types:check`，前端生成物与 specta 对齐。
- **NFR-3**: 无 `RepeatableTask` 残留——全仓 grep `RepeatableTask`/`repeatable_task` 在生产代码（不含测试 seed 注释、不含 ADR 历史文档）零命中。

## Constraints
- **Technical**: 未上线系统，无数据迁移包袱，旧实体可直接删（ADR-028 跨宿主检验节明确）；DB schema 冻结本期不动。
- **Business**: 代码仓内一切内容英文（注释/UI 文案 key），UI 展示文案走 i18n（zh/en 双语）。
- **Dependencies**: 依赖现有 `ledger-db::task/task_run/analysis_dag` 函数；依赖现有 `task_run_start` DAG 执行器。

## Assumptions
- A1: `command`/`network`/`origin_run_id` 在 schema 中是 **NOT NULL**（[schema.sql:120-122](file:///Users/worldzhy/src/ledger/crates/ledger-db/src/schema.sql#L120-L122)），exploring 期创建 task 时回退为占位值：`command=""`、`network="disabled"`、`origin_run_id=""`，待 task_run 真正执行时由执行链补写真实值。DB schema 本期不改（NG2）。
- A2: PendingTasksPage 接入位置（左栏底部菜单 vs 右栏 tab）在 Plan 阶段定，默认倾向右栏新增「待确认」入口点。
- A3: 「打开会话窗口」与 task 的绑定——当前会话模型（conversation session）如何与 task 关联，沿用现有 session 机制，不新建多窗口。

## Acceptance Criteria

### AC-1: 旧链彻底移除
- **Type**: `rule`
- **Given**: 全仓生产代码
- **When**: grep `RepeatableTask` 与旧命令名 `run_task`/`list_tasks`/`save_task`/`delete_task`
- **Then**: 生产代码（Rust 非测试、TS/TSX、bindings、api）零命中
- **Pass Condition**: `rg "RepeatableTask|run_task|list_tasks|save_task|delete_task" src crates src-tauri --type-add 'rust:*.rs' -g '!**/*test*' -g '!**/.trae/**'` 无生产匹配
- **Evidence**: 命令输出 + types:generate 重新生成后无 RepeatableTask.ts

### AC-2: 创建 task 闭环
- **Type**: `rule`
- **Given**: 左栏 tasks tab
- **When**: 点击「新建 task」按钮
- **Then**: 前端新建 session 并切到该会话；新会话内出现「创建 task 引导卡片」；用户在卡片输入一句话目标提交后，调 `create_task`，DB `task` 表出现 status=exploring 的行且绑定该 session_id，左栏列表顶部出现该 task；composer slash 菜单中不再有 create-task / restore-backup 两项
- **Pass Condition**: 前端组件测试断言：按钮点击 → createSession 被调 → 引导卡片渲染 → 提交 → api.create_task 被调；composer 测试断言 builtinCommands 仅剩 create-skill
- **Evidence**: 测试通过输出

### AC-2b: restore 模板在引导卡片内完成
- **Type**: `rule`
- **Given**: 引导卡片已在新会话内打开
- **When**: 用户选择 restore 模板并选定还原点提交
- **Then**: 卡片内联展开 backup picker（复用 RestoreCard 列表 + 连接 override），选定后调 `restoreCreateTask`，task 出现在左栏列表；左栏无 restore 独立入口
- **Pass Condition**: 组件测试断言引导卡片内模板选择 → restore 模板选中 → picker 展开 → restoreCreateTask 被调
- **Evidence**: 测试输出

### AC-2c: task ↔ session 绑定
- **Type**: `rule`
- **Given**: 左栏任务列表中有一条 status=exploring 的 task，其绑定了某 session_id
- **When**: 点击该 task 列表项
- **Then**: 前端 `loadSession(session_id)` 切到该 task 对应的会话窗口，消息历史正确加载
- **Pass Condition**: 前端测试断言点击列表项 → loadSession 被以绑定的 session_id 调用
- **Evidence**: 测试输出

### AC-3: 三态流转
- **Type**: `rule`
- **Given**: 一个 exploring task
- **When**: 用户在会话内选定唯一一个候选 DAG，其 `{nodes, edges}` 写入 `task.dag`；或用户手动触发归档
- **Then**: task.status 分别变为 deliverable / archived；非法跳转（如 archived→exploring）被拒绝；`analysis_dag` 表已整表删除（schema.sql + ledger-db 模块零残留）
- **Pass Condition**: Rust 单元测试覆盖 exploring→deliverable（写 task.dag 后）、deliverable→archived、非法跳转拒绝三例；schema 不含 analysis_dag
- **Evidence**: 测试输出 + schema.sql 无 analysis_dag

### AC-4: DAG 图执行器分步/整体双模式
- **Type**: `rule`
- **Given**: 一个 deliverable task，其定稿 DAG 含多个 extract/transform/load 节点
- **When**: 以「分步模式」发起 task_run
- **Then**: 执行器按拓扑序执行一个节点 → 暂停（`task_run.dag_state` 记录当前节点 + 已完成列表 + 暂停原因）；用户点「下一步」→ 执行下一个节点再停；所有节点完成后 task_run 推到 completed；以「整体模式」发起时一把跑完所有节点不中途停
- **Pass Condition**: Rust 集成测试断言——①分步模式执行第一个节点后暂停、`dag_state` 正确、第二步继续推进；②整体模式一次跑完且 `dag_state` 终态正确；③非法拓扑（环、悬空边）被拒绝
- **Evidence**: 测试输出 + `dag_state` JSON 列 schema 定义

### AC-5: 生命周期 UI 完整性
- **Type**: `rubric`
- **Dimension**: 全链路（创建→探索→定稿→真跑→归档）在 UI 上的贯通度与一致性
- **Scale**: 1-5
- **Anchors**: 1 = 仅能创建和列表，无法流转；3 = 可创建/列表/归档，但探索与定稿断链；5 = 创建→exploring→定稿→deliverable→双闸门→archived 全程 UI 可操作、状态实时反映、无死按钮
- **Pass Threshold**: >= 4
- **Evidence**: 手动 UI 走查 + 截图

## Open Questions
- [x] ~~OQ-1: PendingTasksPage 接入位置~~ —— 已定（用户拍板 2026-12-01）：deliverable 双闸门确认卡片回到对话流内，独立 PendingTasksPage 撤销删除，不再找右栏/左栏入口。
- [x] ~~OQ-2: `command`/`network`/`origin_run_id` 在 exploring 期为 NULL 是否被 schema 允许~~ —— 已定：schema NOT NULL，回退占位值（见 A1）。
- [x] ~~OQ-3: 「打开会话」与 task 的绑定方式~~ —— 已定（用户拍板 2026-12-01）：创建 task 时自然新建 session，AI 在新会话输出引导卡片；task 行绑定 session_id，点击 task 列表项切到对应会话（见 FR-3d）。
