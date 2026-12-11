# Ledger 项目持久化边界完整重构

## Context

当前项目持久化同时存在 SQLite、JSON、JSONL 和多个私有内容目录。Connection 等记录存在双写，会话、Run、Review、Catalog、Policy 仍以文件为权威；Transform 保留独立 Parquet 路径和重复引用字段；Imported、Script、Generated 的所有权与版本语义没有统一。

用户已明确选择本轮全部重构。方案不考虑改动成本，不为未上线系统保留旧字段、旧路径、迁移层或双读双写。

Ledger 是应用托管项目，不是通用 IDE 工作区。应用管理的输入、执行实现、生成内容、派生数据和运行状态统一归 `.ledger/`；项目根只保留用户明确直接维护的声明文件。目录按可变性、版本与生命周期划分，不按“人写还是 Agent 写”划分。

核心原则：

1. SQLite 是结构化状态、当前指针、关系和审计的唯一真相。
2. 文件系统是文件内容、大二进制和流式日志的唯一真相。
3. 同一状态不得同时存在 JSON 与 SQLite 两份权威副本。
4. Imported、Script、Parquet 和 Generated 的历史内容均不可变；可变的是 SQLite 中的当前指针。
5. 物理寻址由对应 catalog/store 内部完成，业务层只使用 ID、逻辑路径加哈希或 DatasetRef。
6. `run` 与 `task_run` 是独立聚合，不得合并。

### 为什么保留 `.ledger/`

`.ledger/` 是项目根目录中用户内容与应用托管内容的所有权边界，不是无意义的包装层。它统一承载读取排除、宿主写入、细粒度容器挂载、Snapshot/恢复和垃圾回收规则；如果删除这一层，这些规则就会退化为对 imports/scripts/generated/parquet/sessions/runs 等目录名的持续排除清单。

项目根允许 `ledger.checks.json`、依赖声明和其他用户直接维护的文件，因此“整个项目根完全私有”的前提不成立。保留 `.ledger/` 可以让用户文件与应用内部状态独立移动、备份、重建和回收。

## 目标结构

```text
<project>/
├── ledger.checks.json                         # 用户直接维护的项目声明
└── .ledger/
    ├── ledger.db                                # 项目全部结构化状态与当前指针
    ├── imports/<hash>/<filename>              # 不可变外部导入内容
    ├── scripts/<hash>.sql                     # 不可变 SQL 转换脚本内容
    ├── scripts/<hash>.py                      # 不可变 Python 转换脚本内容
    ├── generated/
    │   ├── objects/<hash>/<filename>          # 不可变 Generated 内容版本
    │   └── tmp/<runId>/                       # Agent/Run 写入暂存区
    ├── parquet/
    │   ├── <hash>.parquet                     # 不可变派生数据集
    │   └── tmp/                               # 临时 Parquet
    ├── sessions/<sessionId>/                # 会话工具的非 Parquet 内容
    ├── runs/<runId>/
    │   ├── stdout.log
    │   └── stderr.log
    ├── snapshots/<runId>/                     # 根目录用户文件的快照
    ├── commands/                              # Markdown 文件协议
    └── skills/                                # Markdown 文件协议
```

Generated 的当前文件不通过覆盖 `objects/` 表达。SQLite 保存 `logical_path → current_hash`，每次写入产生新内容版本；Run、Snapshot 和其他记录引用明确哈希。工作区恢复同时恢复根目录用户文件与 Generated 当前指针，不重写不可变历史内容。

应用级 `config.json`、`model.json`、`self-check.json` 和全局 commands/skills 继续放操作系统应用配置目录。模型配置继续使用 `model.json`，与 `ModelSettings`、`ModelEndpoint`、`model_infer` 和 registry 的 model 命名空间保持一致，不孤立引入 `llm.json` 同义名。用户目录下的 `~/.ledger/projects/` 不再保存项目数据库；项目状态只保留 `<project>/.ledger/` 一个根。

## 实施方案

### 1. 新增 ADR 并重建项目契约

- 新增 ADR，关联并明确取代 ADR-029/032/038/040 中被本方案替代的持久化细节；历史 ADR 正文不改写。
- 在 naming registry 登记表、字段、逻辑路径、物理路径和 IPC 变化。
- 提升 `SCHEMA_VERSION`，沿用未上线阶段重建策略；不增加 legacy fallback、迁移脚本或 JSON/SQLite 双写。
- `ledger_db::open(project_dir)` 直接打开 `<project>/.ledger/ledger.db`；删除 `LEDGER_HOME`、`~/.ledger/projects/<path-hash>/`、`project-path` sidecar 和基于绝对路径哈希的数据库寻址。项目身份与元数据随项目数据库保存，移动或备份项目时内容与状态保持在同一目录。
- 全局项目列表和模型等跨项目配置仍由操作系统应用配置目录管理，不与项目数据库混放。
- 开发期重置清理失去引用的内部内容；commands、skills 和用户显式导出到项目外的文件不受影响。

### 2. SQLite 承载全部结构化状态

- **Conversation**：`conversation_session`、`conversation_message`、`message_tool_call`；消息 ID 稳定，`(session_id, ordinal)` 唯一。
- **审计**：`tool_call`、`context_record` 及上下文明细；关联会话、消息、Run/TaskRun 和授权。
- **Review**：`review_entry` 按 `(transform_id, sequence)` 追加，保存 `result_hash`；复合外键保证条目属于对应 Transform 结果版本。
- **Run**：`run`、`run_artifact`、`run_verification`、规则快照、规则结果、依赖和 Snapshot 元数据；产物 `(run_id, path)` 唯一。
- **ImportedFile**：`imported_file` 表保存 ID、原始文件名、内容哈希、大小、格式和导入时间；DatasetRef 使用 ImportedFile 身份和哈希，不再把导入文件表示为工作区相对路径。
- **GeneratedFile**：当前表以逻辑路径唯一，保存 current_hash、大小和来源；版本表以 `(logical_path, hash)` 唯一，记录来源会话/Run、创建时间和保留关系。
- **Script / TransformScript**：Script 按 `(script_hash, language)` 保存不可变内容版本；TransformScript 以独立 `script_id` 保存名称、语言、内容哈希和创建时间。DAG 只引用 Python 内容哈希，会话转换按 `script_id` 读取定义。
- **Connection/Catalog**：连接注册、`connection_catalog`、`connection_resource` 和资源结构进入 SQLite，`(connection_id, resource)` 唯一。
- **Policy**：项目策略和项目/连接授权进入表，以完整授权键建立唯一约束；凭证仍只放系统钥匙串。
- **Transform/Parquet**：删除 `result_ref`，只保留 `result_hash`；`evidence_ref` 改为 `evidence_hash`，两者均引用 `parquet(sha256)`；删除 Diff 同类冗余路径字段。
- **不可变约束**：审计、上下文、Review 和运行规则快照禁止更新/删除；Transform 的 result/evidence/semantic 哈希登记后不可变；`review_counts` 改为查询投影。
- 成功/失败状态与结果字段的合法组合由 CHECK、外键和 Rust 类型共同闭合；内容哈希只接受完整小写 SHA-256。

### 3. Conversation 与审计单源化

- `ledger-agent-tools/src/session.rs` 改为 SQLite repository；创建、加载、列表、重命名、置顶和消息追加不再读写 `session.json`。
- `ledger-agent-runtime/src/conversation/` 改为短事务和增量消息写入，不再整份覆盖会话。
- `audit.rs`、工具执行和模型上下文记录写入审计表；TraceGraph 改为 SQL 投影。
- 工具结果消息、调用审计和产生的永久授权在同一事务提交。
- Tauri 会话和上下文命令直接查询数据库投影。

### 4. Run 与 Snapshot 单源化

- `execute.rs`、`checks.rs`、`snapshot_lifecycle.rs` 事务化写入 Run、Artifact、Verification、规则快照和 Snapshot 元数据。
- 根目录 `ledger.checks.json` 仍是用户输入；运行时规则副本进入 SQLite，不再生成 `.ledger/runs/<id>/checks.json`。
- stdout/stderr 仍写日志文件；Run 加载时有界读取，数据库不保存整份大日志。
- 删除 `run.json` 权威读写及失效的物理路径字段。
- Snapshot 保存根目录用户文件，并以 `(logical_path, hash)` 列表固定 Generated 当前版本；恢复同时还原文件和 Generated 当前指针。

### 5. Review 改为有序数据库日志

- `review.rs`、`preview.rs` 按 sequence 读取完整条目并派生行状态。
- 动作校验和批量条目插入在同一事务完成，保持 ADR-040 两阶段状态机。
- 复核不改写结果 Parquet，不重算或更新 result/evidence/semantic 哈希；计数由查询派生。
- 删除 `reviews.jsonl` 和 `.ledger/transforms/` 的生产读写。

### 6. Connection、Catalog 与 Policy 单源化

- 连接保存、删除、测试和解析统一使用数据库 repository；删除 `connections.json` 回退和隐式补连接父记录逻辑。
- Catalog discover 事务化替换对应连接的 catalog/resource 快照；prompt 不再宣称写 `catalog.json`。
- 项目策略加载、授权、撤销和运行时 `authorize` 全部走 SQLite；删除 `policy.json` 和旧授权迁移。
- 内存快照只能作为从数据库加载的缓存，不得成为第二权威。

### 7. Imported 与 Script 不可变内容存储

- 导入文件写入 `.ledger/imports/<hash>/<filename>`；同名不覆盖，相同内容可复用，ImportedFile 记录保存身份和元数据。
- DatasetRef 增加 ImportedFile 引用；ProjectFile 不再同时承担导入文件和工作区文件两种语义。
- 上下文采样、Preview、DAG 定稿和执行器通过 ImportedFile 解析器读取并校验哈希。
- SQL 与 Python 脚本分别写入 `.ledger/scripts/<hash>.sql` 和 `<hash>.py`；修改产生新哈希和新版本。`script.write` 另建独立 `transform_script` 命名定义，不使用 Generated 可变路径。
- SQL 与 Python Transform 统一保存 `TransformSpec.Script.scriptId`；Scripts 面板、候选 DAG 预览和执行器共享同一不可变源码解析契约。会话卡片与右侧 inspector 在执行前展示完整定义，用户确认冻结 DAG 后由独立 TaskRun 执行。

### 8. Generated 使用逻辑路径与不可变版本

- Agent 文件工具只接受 Generated 逻辑相对路径，不接受物理 objects 路径。
- 写入流程为：写 `.ledger/generated/tmp/<runId>/` → 校验并计算哈希 → 原子写入 `objects/<hash>/<filename>` → 事务更新版本记录和当前指针 → 清暂存。
- Run 容器只挂载 Generated 暂存区为可写；Imported、Script、Parquet 和已提交 Generated versions 均只读。
- Run 完成后统一登记新增、修改和删除；Run Artifact 与 Snapshot 引用具体版本，而不是可能被覆盖的当前路径。
- GeneratedFile 当前投影服务 UI 和后续 Agent 写入；历史 Run Preview 始终解析其记录哈希。
- 引用计数覆盖当前指针、Run、Snapshot、Diff、Transform 和其他数据集引用；只在最后引用消失后回收内容。
- 用户显式导出到项目外是独立操作，不自动在项目根生成文件。

### 9. Parquet 统一写入、寻址与回收

- Extraction、Transform、Diff、Query、Backup 最终产物统一为 `.ledger/parquet/<hash>.parquet`。
- 所有临时 Parquet，包括 extraction/diff/query/transform/reviewed 和连接 Preview，统一进入 `.ledger/parquet/tmp/`。
- Transform 在 staging 完成 `prepare_reviewable`，再写入 result/evidence blob 并登记哈希；失败记录不产生成功产物。
- 提交流程统一为：验证内容与哈希 → 原子 rename → 事务登记索引和领域记录 → 清 staging；失败时回收未引用 blob。
- 删除 `touch_index` 和 Transform 私有 Parquet 目录。
- catalog 独占 `ID/DatasetRef → 记录 → 哈希 → 路径 → 内容校验`；业务层不得自行拼路径。
- 所有 SQL/Python 转换都由任务 DAG 的 TransformExecutor 按 TransformScript 执行，只产生带 `taskId`、`parentRunId`、`nodeId` 的 TransformRecord、统一 Parquet 与 DatasetRef，不生成 CSV 会话产物；其他工具的非 Parquet 会话产物仍进入 `.ledger/sessions/<sessionId>/`。

### 10. 前端、生成物与旧实现清理

- 重新生成 `bindings.ts`、`src/lib/generated/*`、`schemas/*`，禁止手改生成物。
- Local files 改为数据库投影：Imported files 展示 ImportedFile 与已提交提取批次；Generated files 展示 GeneratedFile 当前版本与 Transform 结果；Diff results 独立。
- 保持 Parquet、Run Diff、Preview、Task Run 审批和复核交互；历史产物按记录哈希预览。
- Trace/Run 详情使用逻辑记录和哈希标签，不展示已删除的 JSON 路径。
- 删除旧路径 helper、JSON/JSONL 生产读写、旧目录回退和 legacy 测试。
- 更新当前设计文档、naming registry、类型注释、工具 prompt 和示例脚手架。

## 关键文件

- `crates/ledger-db/src/schema.sql`、repository 与行映射模块
- `crates/ledger-types/` 的 Conversation、Run、ImportedFile、GeneratedFile、Script、Transform、Review、Catalog、Policy 契约
- `crates/ledger-agent-tools/src/{session,audit}.rs`、文件写入工具与相关工具
- `crates/ledger-agent-runtime/src/conversation/`、`execute.rs`、`checks.rs`、`snapshot*`
- `crates/ledger-agent-context/` 的 ImportedFile 元数据与采样
- `crates/ledger-workspace/src/store.rs`、`dag.rs`、`executor/`、`transform/` 与连接/授权调用方
- `crates/ledger-parquet-catalog/` 与共享内容存储实现
- `crates/ledger-settings/` 的 Connection/Catalog/Policy 持久化
- `src-tauri/` IPC、示例脚手架、前端消费代码与生成物

## 验证

1. **Conversation**：重启恢复、消息顺序、悬空工具结果修复、消息与审计事务一致性。
2. **Run/TaskRun**：独立生命周期、规则快照、日志有界读取、Snapshot 恢复根目录文件与 Generated 当前指针。
3. **Imported/Script**：不可变内容、同名导入、篡改拒绝、DAG 重跑解析同一版本。
4. **Generated**：逻辑路径新增/修改/删除、当前指针、历史 Run Preview、Snapshot 恢复、共享版本回收和容器写边界。
5. **Review**：批量动作原子性、顺序派生、不可变约束、复核前后 blob 与哈希不变。
6. **Connection/Policy**：连接与 Catalog 单源、授权唯一性、撤销与运行时鉴权、钥匙串边界不变。
7. **数据库与 Parquet**：项目数据库只位于 `<project>/.ledger/ledger.db`，项目移动后无需路径哈希重定向；五类最终产物路径、临时目录隔离、完整哈希与篡改检测、共享引用回收。
8. 执行 `cargo fmt --all -- --check`、`cargo check --workspace --all-targets`、相关包测试和完整 `cargo test --workspace`。
9. 运行类型/Schema 生成与漂移检查；在 `ledger-ui` 容器执行 `npm run check`、完整 `npm test` 和 `npm run build`。
10. 核对测试项目磁盘：结构化状态不再写入旧 JSON/JSONL，内容、日志和暂存文件均位于目标路径；分别报告实际通过与未验证项。
11. 保留现有未提交改动；不提交、不主动构建 macOS 安装包。
