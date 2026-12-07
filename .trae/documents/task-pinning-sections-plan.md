# 任务三区与置顶计划

## Context

任务列表需要明确分为“新建任务、置顶任务、任务”三个区。当前只有会话拥有 `pinned`，任务模型没有置顶状态，因此需要补齐任务自己的持久化契约，不能复用会话置顶或只做静态分组。

**破坏性影响：当前仓处于预上线数据库策略，`SCHEMA_VERSION` 从 7 升至 8 后，已有项目数据库会按现有机制删除并从空库重建。**

## 推荐方案

### 1. 任务持久化与命令契约

- `task` 表增加 `pinned INTEGER NOT NULL DEFAULT 0`，`TaskRow` 和 `TaskDto` 增加非可选 `bool pinned`。
- 新建任务、恢复任务及全部测试 fixture 显式使用 `pinned: false`；查询和插入同步覆盖该字段。
- 新增幂等命令 `task_set_pinned(taskId, pinned)`，返回更新后的 `TaskDto`；不复用语义不同的 `task_update_status`。
- 任务不存在时返回现有 `InvalidRequest`；直接置顶已归档任务时拒绝。
- 归档任务不可置顶：归档与清除置顶在同一条状态更新 SQL 中完成，保证原子性。
- 在 Tauri 命令注册表与绑定导出注册新命令，通过现有 `npm run types:generate` 重新生成 TypeScript 绑定，不手工编辑生成文件。

### 2. 三区前端结构

- 第一区沿用当前独立、整行、左对齐的“＋ 新建任务”，不增加“Tasks”标题，也不回到页签所在轴。
- `TasksCard` 始终渲染“置顶任务”和“任务”两个 section；置顶区为空时显示短空文案，普通区为空时沿用现有空状态。
- 使用两次 `filter` 稳定分组，不原地排序；每组保持后端现有 `created_at` 顺序，任务不会同时出现在两个区。
- 抽取局部 `renderTask`，两个区复用完全相同的导航式任务行、执行展开和更多操作。
- 非归档任务的更多操作区增加“置顶 / 取消置顶”；成功后刷新并关闭更多区，失败保留现有错误提示，不做乐观更新。
- 归档、删除、执行和打开会话行为保持不变；归档行不显示置顶入口。

### 3. 中英文与测试

- 在任务字典中增加 `pinned`、`tasks`、`pinnedEmpty`、`pin`、`unpin`，复用统一 `AppCopy` 类型。
- Rust 测试覆盖置顶持久化、幂等、不存在任务、归档拒绝置顶、归档原子清除置顶及 schema 重建行为。
- 前端组件测试覆盖三区空态、稳定分组、置顶与取消置顶参数和刷新、归档行无置顶入口，并保持现有五项任务行测试通过。

## 关键文件

- 数据层：`crates/ledger-db/src/schema.sql`、`crates/ledger-db/src/lib.rs`、`crates/ledger-db/src/task.rs`。
- 命令层：`src-tauri/src/commands.rs`、`src-tauri/src/lib.rs`、`src-tauri/src/bindings.rs`、`src-tauri/src/workbench.rs`。
- 其他 `TaskRow` 构造点：`crates/ledger-workspace/src/dag.rs`、`crates/ledger-workspace/src/transform/tests/retention.rs`、`crates/ledger-agent-tools/src/tools/business/entity/finalize.rs`。
- 前端：`src/lib/api.ts`、生成的 `src/lib/bindings.ts`、`src/features/run/tasks-card.tsx`、`src/features/run/tasks-card.test.tsx`、`src/i18n/{types,en,zh}.ts`。
- `src/features/conversation/sidebar/index.tsx` 已满足第一区形态，无需继续改动。

所有文件均基于当前工作树做最小编辑，保留复核模型及其他在途改动，不回滚或覆盖无关内容。

## 验证

1. 运行 `cargo test -p ledger-db` 及受影响的任务构造点测试，确认置顶契约和 schema 版本行为。
2. 执行 `npm run types:generate` 后运行生成绑定一致性检查。
3. 在 Node 容器中运行任务列表测试、其余非既有失败前端测试、Prettier 和差异检查。
4. TypeScript 全量检查保留当前基线的 `ReviewCounts` 错误签名，不得出现本次新增错误。
5. 实际应用验证三区布局、置顶跨区移动、取消置顶、归档清除置顶及重新启动后的持久化；若 macOS 钥匙串授权仍阻断，则明确保留该项，不声称视觉验收完成。
