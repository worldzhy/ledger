# 大文件拆分计划

## Context

当前仓库有七个手写生产文件超过 1000 行。逐文件核对实现与测试边界后，本次拆分五个职责已经分离但仍集中在单文件中的模块；`deliver.rs` 和 `dag.rs` 的实现分别只有约 735 行和 468 行，大行数主要来自内联测试，保留现状，避免为降低行数制造无意义的模块边界。

目标是降低单个实现文件的认知负担，同时保持行为、公开路径、进程间通信、Specta 导出和连接器传输契约完全不变。排除生成物 `src/lib/bindings.ts` 与独立测试文件 `crates/ledger-connector-runtime/tests/mcp.rs`。

## 统一约束

- 只移动定义、调整导入和最低限度的模块可见性；不改函数签名、状态转换、结构化查询语言、错误文本、提示词、序列化属性或命令属性。
- 不新增 trait、service、facade 等抽象，不合并现有连接器实现，不顺手修改无关代码。
- `src-tauri/src/bindings.rs` 与命令注册路径保持不变；子模块中的公开命令和数据传输对象由根模块重新导出。
- 测试随被测职责移动，保留原断言与测试数据；跨测试组复用的 fixture 放入共享测试模块。
- 不主动运行 `types:generate`，不修改生成物；最终仅以 `types:check` 验证无漂移。

## 实施方案

### 1. 拆分 DAG 执行器

将 `crates/ledger-workspace/src/executor.rs` 改为 `executor/` 目录：

- `mod.rs`：保留公开入口 `execute_graph`、步进暂停判断和子模块声明；重新导出 `preview_graph`、`PreviewOutcome`、`PreviewSink`，保持原公开路径。
- `graph.rs`：承接 `topological_order`。
- `runtime.rs`：承接 `NodeRuntime`、运行注册表恢复、输入数据集解析、输出记录与 `DagState` 持久化等共享运行时职责。
- `extract.rs`、`transform.rs`、`load.rs`：分别承接三类节点执行及其私有辅助函数，保留项目文件、连接器、MCP、复核门和第二道写入检查的现有调用顺序。
- `preview.rs`：承接预览结果类型、预览主流程和 sink 测量复用逻辑。
- `tests/`：复用 `transform/tests/` 的组织模式，将共享 runner、连接器桩和数据构造放在 `tests/mod.rs`，其余按 topology、extract、preview、transform、review 分组。

依赖保持单向：执行入口与 preview 使用 graph、runtime 和节点模块，节点模块只使用 runtime 与既有领域模块，不反向调用执行入口。

### 2. 拆分 Tauri workbench 命令

将 `src-tauri/src/workbench.rs` 改为 `workbench/mod.rs`，保留已有 `workbench/dag.rs`：

- 根模块保留 connection 与 dataset 命令、`LIST_LIMIT`、`dataset_label`，并统一重新导出 DAG、task-run、restore、backup 的公开类型和命令。
- `dag.rs` 在现有投影与测试之外承接 `task_get_graph`，继续复用父模块的 `dataset_label`。
- `task_run/mod.rs` 承接 task-run 数据传输对象、列表查询和状态聚合、deliverable 读取、sink 审批与取消、运行记录读取等共享职责。
- `task_run/execute.rs` 承接 `task_run_start`、`start_unattended_run`、`task_run_next`、`task_run_abort`。
- `task_run/approval.rs` 承接 `task_run_preview`、`task_run_approve`、`task_run_cancel`。
- `task_run/tests.rs` 承接现有状态聚合测试及其 fixture。
- `restore.rs` 和 `backup.rs` 分别承接恢复任务创建与备份列表命令。

所有 `#[tauri::command]` 与 Specta 属性随原函数整体移动；`crate::workbench::<command>` 路径和注册表不变。

### 3. 拆分 MCP 连接器

在 `crates/ledger-connector-runtime/src/connectors/mcp/` 下新增职责模块，根 `mod.rs` 只保留 `McpSource`、`Connector` 实现和共享错误构造：

- `transport.rs`：请求超时、认证与地址解析、JSON-RPC 传输和响应解析。
- `tools.rs`：工具分类、查找、只读判断与 SQL 工具参数选择。
- `rows.rs`：结果行提取、列推断和标量转换；跨模块引用 Snowflake 十进制转换时使用 crate 完整路径。
- `session.rs`：`SqlSession`、语句执行和计数。
- `query.rs`：单语句只读校验。
- `mutate.rs`：写策略分发、快照、增删改与组合结果。

现有 `sql.rs` 继续作为唯一 SQL 生成实现，现有集成测试 `tests/mcp.rs` 不移动，继续锁定握手、请求头、协议与错误行为。

### 4. 缩减 AgentRuntime 主文件

将 `crates/ledger-agent-runtime/src/agent.rs` 改为 `agent/` 目录：

- `mod.rs` 保留 `ApprovalGate`、`EventSink`、`AgentRuntime`、`TurnLocks`、授权状态和完整会话执行循环，不切断共享的审计、授权与 transcript 状态流。
- `history.rs` 承接缺失工具结果修复及对应测试。
- `prompt.rs` 承接系统提示词与状态标签函数；提示词内容保持字节一致。
- `grants.rs` 承接连接授权键、永久授权记忆及对应测试。

现有公开类型路径保持 `ledger_agent_runtime::agent::<type>` 不变。

### 5. 拆分 PostgreSQL 写策略

将 `crates/ledger-connector-runtime/src/connectors/postgres/mutate.rs` 改为 `mutate/` 目录：

- `mod.rs` 保留 `dispatch`、行快照、占位符和标量绑定等共享原语，保留现有 Rustdoc 链接目标。
- `listed.rs` 承接 update、insert、upsert 基础策略。
- `delete.rs` 承接按批次删除、全量删除和删除未列出记录。
- `sync.rs` 承接三种基础写策略与删除未列出记录的现有组合，不新增通用结果合并抽象。

`postgres/mod.rs` 仍只调用 `mutate::dispatch`，现有测试位置不变。

## 实施顺序与验证

按依赖和风险从叶子到组合根执行，每阶段只运行对应测试：

1. AgentRuntime 辅助职责：`cargo test -p ledger-agent-runtime agent::`。
2. PostgreSQL 写策略：`cargo test -p ledger-connector-runtime --lib connectors::postgres::`，再编译其集成测试；只有具备真实数据库条件时才执行 ignored 数据库套件，并单独说明结果。
3. MCP 连接器：`cargo test -p ledger-connector-runtime connectors::mcp::` 与 `cargo test -p ledger-connector-runtime --test mcp`。
4. DAG 执行器：`cargo test -p ledger-workspace executor::`。
5. Tauri workbench：`cargo test -p ledger --lib workbench` 与 `npm run types:check`。

最终统一执行：

- `cargo fmt --all -- --check`
- `cargo clippy -p ledger-workspace -p ledger-agent-runtime -p ledger-connector-runtime -p ledger --all-targets -- -D warnings`
- `cargo test --workspace`
- `npm run types:check`
- `git diff --check`

确认 `src/lib/bindings.ts`、`src/lib/generated`、`schemas` 无差异，`deliver.rs`、`dag.rs`、两个命令注册文件无改动。此次不改前端行为与样式，无需浏览器视觉验收。
