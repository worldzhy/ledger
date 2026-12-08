# 缩减 Workbench 文件规模

## Context

本次脚本与 DAG 资源功能把投影 DTO、转换逻辑和测试集中加入了 `src-tauri/src/workbench.rs`，使这个原本已超过 2000 行的命令模块继续膨胀。目标是在不改变功能、DTO/IPC 契约和前端交互的前提下，将独立职责迁入子模块，而不是压缩代码或机械拆分仍属内聚的前端组件。

## 实施方案

1. 修改 `src-tauri/src/workbench.rs`
   - 声明 `mod dag;`，并通过 `pub use` 保持 `crate::workbench::DagGraphDto` 等现有公开路径不变。
   - 将 DAG 节点/边、脚本、数据集、连接和资源 DTO，`From<&TaskGraph>` 投影实现、`first_line` 以及对应单元测试移出。
   - `dataset_label` 留在父模块供 `DagProgressDto` 使用，DAG 子模块通过 `super::dataset_label` 复用。
   - 仅清理移动后失效的 import；命令函数、Specta 注册和数据加载流程不改。

2. 新增 `src-tauri/src/workbench/dag.rs`
   - 原样承接 DAG 投影代码和 `dag_projection_exposes_full_scripts_and_related_resources` 测试。
   - 保持字段、序列化名称和生成 TypeScript 类型完全一致。

3. 前端不做额外拆分
   - `dag-panel.tsx` 的加载、运行控制、画布和节点详情仍是一个内聚面板；`positions` 仅约 34 行，单独抽离收益不足。
   - `scripts-panel.tsx`、`script-detail.tsx`、`dag-resources.tsx` 已为独立职责，`conversation-view.tsx` 只保留跨面板状态联动，均不为了行数增加新间接层。

## 验证

- 在具备 Tauri Linux 依赖的 Rust 容器执行格式检查、完整测试路径 `workbench::dag::tests::dag_projection_exposes_full_scripts_and_related_resources` 和类型导出测试；测试构建继续使用 `TAURI_CONFIG='{"bundle":{"externalBin":[]}}'` 跳过 sidecar 打包检查。
- 确认类型导出不会改变除本次资源 DTO 之外的 `src/lib/bindings.ts` 内容。
- 在 `ledger-ui` 执行 `npm run check`、`npm run fmt:check`、`npx vitest run --maxWorkers=1`。
- 最后执行 `git diff --check`，确认差异仅包含本次功能及上述 Rust 机械拆分。
