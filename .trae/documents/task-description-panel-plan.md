# Task 描述与三视图面板实施计划

## Context

当前 Task 只有名称、状态和 DAG，右侧 Inspector 也将 Task 等同于 DAG 视图，无法在对话中持续沉淀目标、范围、约束与验收标准。本次改动将 Markdown 描述提升为 Task 意图的唯一真源，并把右侧 DAG 页签改为 Task 页签，在其中提供描述、DAG、资源三个平级视图。

已确认的产品边界：

- 描述由用户与 Agent 共同维护；Agent 只在已确认事实变化时更新，不追加聊天摘要、过程记录或运行日志。
- 任何实际文本变更都会使既有 DAG 确认失效，不让模型判断“文字修改还是语义修改”。相同文本保存为无操作。
- 描述更新绝不隐式修改 DAG；旧 DAG 和资源仍可查看，用户重新确认前不能发起新运行。
- 已开始的 Task Run 继续使用启动时的 DAG；运行期间禁止替换为不同 DAG，但允许更新描述和重新确认同一 DAG。
- 资源完全从 DAG 派生，不在 Markdown 中重复维护。

## 前置约束

当前工作树存在一组未提交的 DAG／Trace 改动，覆盖 `commands.rs`、`conversation-view.tsx`、`inspector-panel.tsx`、`dag-tab.tsx`、`dag-panel.tsx`、字典和绑定文件。实施前重新检查状态；以最新工作树为基线做最小修改，禁止回退或覆盖这些改动。若另一会话仍在写入重叠文件，先暂停本任务，避免竞争写入和混合提交。

先新增 `.trae/documents/decisions/043-task-description.md`，记录描述所有权、版本确认和运行中行为，再修改代码；功能代码、ADR、命名注册表和测试在同一里程碑交付。

## 1. 建立 Task 描述与确认版本契约

修改 `crates/ledger-db/src/schema.sql`、`crates/ledger-db/src/lib.rs`、`crates/ledger-db/src/task.rs`：

- `task` 增加 `description TEXT NOT NULL DEFAULT ''`、`description_revision INTEGER NOT NULL DEFAULT 0`、`dag_description_revision INTEGER NULL`。
- 开发阶段 schema version 从 9 升至 10，沿用版本不匹配删库重建策略，不新增迁移框架，也不修改 `task_run` 表。
- `TaskRow`、查询投影和所有构造点同步增加字段；`TaskDto` 暴露 `description`、`descriptionRevision`、`dagDescriptionRevision`。
- 提供事务化描述 compare-and-set：校验 `expectedDescriptionRevision`，真实修改时版本加一；已有 DAG 的任务回到 `exploring`，保留 DAG 和旧确认版本；归档任务拒绝编辑；相同文本不增加版本。
- 提供 DAG 定稿和同图再确认的数据库操作。可运行条件统一为：`status = deliverable`、DAG 存在、`dag_description_revision = description_revision`。
- `task_update_status` 不再允许直接转为 `deliverable`，就绪只能由定稿或再确认入口建立。

数据库测试覆盖无操作保存、并发写入仅一方成功、旧版本不覆盖新内容、任意文本变化使确认失效、归档只读和非法直接进入 `deliverable`。

## 2. 收紧 DAG 定稿、读取和运行状态机

修改 `crates/ledger-workspace/src/dag.rs` 与相关测试：

- 将当前读取拆成 `load_stored` 和 `load_runnable`：前者供面板与已开始的分步运行读取存储 DAG；后者额外执行完整可运行校验，供新运行和预览使用。
- `finalize` 接收期望描述版本，并在同一事务中校验版本、任务状态、活动运行和 DAG 写入；成功时记录当前描述版本并转为 `deliverable`。
- 新增“确认当前存储 DAG”领域操作：只推进确认版本和状态，不改图。
- 存在 `Running`、`AwaitingConfirmation` 或可恢复的 `Failed` Task Run 时，禁止替换为不同 DAG；相同 DAG 的再确认保持合法。这样历史预览与审批依据不会被套用到另一张图。

修改 `src-tauri/src/workbench/task_run/`：

- `task_run_start`、`task_run_preview` 使用 `load_runnable`，并在领取或新建运行时再次进行事务化可运行检查，避免与 Agent 描述更新竞争。
- `task_run_next` 使用 `load_stored`，让已开始的分步运行继续原 DAG；换图保护保证读取到的图没有被替换。
- 描述失效期间禁止开始或恢复运行；同一 DAG 再确认后，既有预览和 sink 审批继续有效，不增加运行版本字段。
- 允许显式取消可恢复的 `Failed` 预览，否则失败记录会永久阻止后续换图。

恢复任务与示例项目的构造点同步生成描述和版本：恢复任务以版本 0 定稿，示例中直接创建的 `deliverable` 任务必须同时写确认版本 0。

## 3. 增加 IPC 并生成契约

修改 `src-tauri/src/commands.rs`、`src-tauri/src/lib.rs`、`src-tauri/src/bindings.rs`、`src/lib/api.ts`：

- 新增 `task_update_description(taskId, description, expectedDescriptionRevision) -> TaskDto`。
- 新增 `task_confirm_dag(taskId, expectedDescriptionRevision) -> TaskDto`。
- `task_get_graph` 改用 `load_stored`，确保探索中、描述待重新确认和归档任务仍能查看旧 DAG 与资源。
- 创建任务时以用户目标生成初始 Markdown；恢复与示例入口使用各自真实任务内容初始化描述。
- 更新 `.trae/documents/naming-registry.md` 的 IPC、工具、审计来源、计数与消费方记录。
- 通过 `npm run types:generate` 重建 `src/lib/bindings.ts`、`src/lib/generated/*` 和 `schemas/*`，不手工编辑生成物。

## 4. 让 Agent 持续维护当前任务描述

修改 `crates/ledger-agent-tools/src/tools/mod.rs`、`crates/ledger-agent-tools/src/tools/task.rs`、`crates/ledger-agent-runtime/src/conversation/mod.rs`、`prompt.rs`：

- 复用 `task.provenance.sessionId` 与 `ToolContext.session_id` 的现有绑定，反查当前会话唯一任务；不增加 `ConversationSession.taskId`，也不允许模型传入任意任务 ID 更新其他任务。
- 新增 `task.update_description`，参数为完整 Markdown 和 `expectedDescriptionRevision`。冲突时返回最新描述与版本，要求 Agent 合并后重试，禁止盲目覆盖。
- `task.finalize` 同样从会话解析任务，并增加期望描述版本；保留原有审批和 DAG 校验。
- 给 `Tool` 增加默认需要审批的能力标记，仅描述更新工具关闭逐次审批；运行时保留参数校验、任务绑定、审计与工具完成事件，审计来源增加 `Automatic`。不另建授权系统。
- 每轮系统提示注入当前任务的完整描述、描述版本和 DAG 确认状态；明确仅在目标、范围、约束、验收标准或未决问题出现已确认变化时更新，不记录过程，不隐式改图。
- 前端 `use-conversation.ts` 在 `task.update_description` 和 `task.finalize` 成功时递增现有 `tasksRevision`，失败或冲突不刷新为成功状态。

## 5. 将 DAG 页签重构为 Task 三视图

基于最新工作树修改 Inspector、`dag-tab.tsx`（重命名为 `task-tab.tsx`）、`tasks-card.tsx`、`conversation-view.tsx`、`dag-panel.tsx`、`dag-resources.tsx`：

- 外层页签及状态键由 `dag` 改为 `task`，标签改为 Task；点击任意任务后默认打开描述视图，内部切换“描述 / DAG / 资源”。
- Task 选择器使用全部任务，包括探索中和归档任务；原 `useDeliverableTasks` 仅服务审批区域，审批选择与 Task 面板选择分离，避免选择探索任务后被重置。
- Task 面板拥有当前任务、内部视图、共享 DAG 投影和刷新状态；DAG 与资源视图消费同一份投影。将资源列表从 DAG 面板底部移出，复用 `DagResources` 为独立视图。
- 无 DAG 时描述仍可编辑，DAG 与资源显示各自空态；归档任务可查看但不可编辑或运行。

描述视图：

- 使用 `react-markdown` 与 `remark-gfm` 渲染只读预览，不启用原始 HTML；复用现有 `Textarea` 编辑源码，提供明确的编辑、保存和取消操作。
- 保存携带打开草稿时的描述版本；干净编辑器可跟随 Agent 外部更新，未保存草稿绝不被覆盖。
- 冲突时使用常驻结果块同时保留用户草稿和最新服务端内容，由用户合并或明确采用最新版本后重试，不使用瞬时提示。

DAG 视图：

- 保留当前图、运行记录和执行控制；描述待重新确认时显示常驻状态说明，禁用新运行和预览。
- 提供“确认当前 DAG”操作，携带最新描述版本；确认过程不修改图。

补齐中英文 i18n、工具标签和可访问名称，用户可见视图名使用“描述”而非“Markdown”。

## 6. 行为测试与验收

Rust 测试：

- 描述 compare-and-set、确认失效、同图再确认、归档只读和非法状态转换。
- `Running` 分步运行可继续原图；`Running`、`AwaitingConfirmation`、`Failed` 均阻止换图；失败预览可取消后再换图。
- 描述变化后新 start／preview 拒绝；同图再确认后原预览与 sink 审批仍可恢复。
- start／preview 与描述更新、定稿并发时不会领取失效任务。
- Agent 描述更新无需审批但不能跨会话、不能写 DAG；冲突返回最新版本；定稿仍需审批。
- 恢复任务与示例任务满足新的可运行条件。

前端测试：

- 点击探索任务不会跳选其他任务，审批列表不会重置 Task 选择。
- 三个视图切换、无 DAG／无资源空态、归档只读和待确认运行禁用。
- Markdown 与 GFM 渲染、原始 HTML 不执行。
- Agent 更新不覆盖脏草稿；保存冲突保留草稿并显示最新内容。
- 同图确认携带最新版本；两个任务工具仅在成功时触发刷新。

验证命令：

```bash
cargo test -p ledger-db -p ledger-workspace -p ledger-agent-tools -p ledger-agent-runtime
cargo test -p ledger --lib
npm run types:generate
npm run verify
npm run tauri build
```

启动应用完成端到端验收：创建无 DAG 任务并编辑描述；Agent 自动更新且无审批卡片、无摘要或运行日志；制造并发编辑并确认草稿不丢失；定稿后运行；修改描述后旧 DAG／资源仍可见但新运行被拒绝；重新确认同一 DAG 后恢复原预览与运行；分步运行期间更新描述后仍能继续原图。

## 主要修改位置

- `crates/ledger-db/src/task.rs`
- `crates/ledger-workspace/src/dag.rs`
- `crates/ledger-agent-tools/src/tools/task.rs`
- `crates/ledger-agent-runtime/src/conversation/mod.rs`
- `src-tauri/src/commands.rs`
- `src-tauri/src/workbench/task_run/`
- `src/features/inspector/task-tab.tsx`
- `src/features/run/dag-panel.tsx`
- `src/features/conversation/conversation-view.tsx`
