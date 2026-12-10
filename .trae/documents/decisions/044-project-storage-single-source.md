# ADR-044：项目内唯一状态根与 SQLite／文件内容单源化

- 状态：已接受
- 日期：2026-12-09
- 取代：ADR-029 决策一中全局项目数据库与路径哈希寻址、ADR-032 中被统一临时目录和完整哈希命名替代的存储细节、ADR-038 中 Transform 私有产物路径与冗余路径字段、ADR-040 决策四中 `reviews.jsonl` 持久化方式；仅取代这些持久化细节，不推翻各 ADR 的其他领域决策
- 相关：ADR-028（Task Run 与数据产物）、ADR-029（SQLite 元数据存储）、ADR-032（Parquet 统一存储）、ADR-033（变换沙箱）、ADR-038（TransformResult 与复核门）、ADR-040（Review 两阶段状态机）、ADR-042（本地变换任务图）、ADR-043（Task 描述版本）

## 背景

现有持久化把结构化状态分散在 SQLite、JSON 与 JSONL 中：Connection 等记录双写，Conversation、Run、Review、Catalog 和 Policy 仍以文件为权威，同一状态可能有两份真相。Transform 同时保存哈希与物理路径，并使用私有 Parquet 目录；Imported、Script、Generated 的内容所有权、当前版本与历史版本没有统一边界。

Ledger 管理的是应用托管项目，不是通用 IDE 工作区。项目根目录可以保留用户直接维护的 `ledger.checks.json`、依赖声明等文件；应用管理的输入、实现、生成内容、派生数据和运行状态统一归 `.ledger/`。本轮未上线重构直接建立新契约，不保留旧字段、旧路径、迁移层、legacy fallback 或 JSON／SQLite 双读双写。

## 决策一：每个项目只有一个状态根

项目全部结构化状态、当前指针、关系和审计只保存在：

```text
<project>/.ledger/ledger.db
```

`ledger_db::open(project_dir)` 直接打开该数据库。删除 `LEDGER_HOME`、`~/.ledger/projects/<path-hash>/`、`project-path` sidecar 以及基于项目绝对路径哈希的数据库寻址。项目身份与元数据随项目数据库保存；移动或备份项目时，状态与内容位于同一项目目录，不需要路径重定向。

全局项目列表和其他跨项目配置仍由操作系统应用配置目录管理，不与项目数据库混放。应用级 `config.json`、`model.json`、`self-check.json` 和全局 commands／skills 的位置不变；模型配置继续使用 **`model.json`**，与 `ModelSettings`、`ModelEndpoint`、`model_infer` 的命名保持一致，不引入 `llm.json` 同义名。

## 决策二：文件系统只保存内容、流式日志与文件协议

SQLite 是结构化状态的唯一真相；文件系统是文件内容、大二进制和流式日志的唯一真相。应用托管的文件只保留以下类别：

```text
<project>/
├── ledger.checks.json                         # 用户直接维护的项目声明
└── .ledger/
    ├── ledger.db                              # 唯一结构化状态根
    ├── imports/<hash>/<filename>              # 不可变 Imported 内容
    ├── scripts/<hash>.py                      # 不可变 Script 内容
    ├── generated/
    │   ├── objects/<hash>/<filename>          # 不可变 Generated 内容版本
    │   └── tmp/<runId>/                       # Agent／Run 写入暂存区
    ├── parquet/
    │   ├── <hash>.parquet                     # 不可变派生数据集
    │   └── tmp/                               # 全部临时 Parquet
    ├── sessions/<sessionId>/                  # 会话工具的非 Parquet 内容
    ├── runs/<runId>/                          # Run 的 stdout/stderr 等流式日志
    ├── snapshots/<runId>/                     # Snapshot 的根目录用户文件
    ├── commands/                              # Markdown 文件协议
    └── skills/                                # Markdown 文件协议
```

除此之外，不再为 Conversation、Run、Review、Connection、Catalog、Policy 或 Transform 维护 JSON／JSONL 权威记录。`session.json`、`tool-calls.jsonl`、`context.jsonl`、`run.json`、运行目录 `checks.json`、`reviews.jsonl`、`connections.json`、`catalog.json` 和 `policy.json` 均退出生产读写。`ledger.checks.json` 仍是用户输入，但运行时规则快照进入 SQLite。

原导入目录名 `original/` 统一改为 **`imports/`**。导入内容按 `<hash>/<filename>` 不可变保存，同名文件不互相覆盖，相同内容可以复用。Extraction、Transform、Diff、Query、Backup 的最终 Parquet 统一进入 `.ledger/parquet/<hash>.parquet`；包括 extraction／diff／query／transform／reviewed 和连接 Preview 在内的临时 Parquet 统一进入 `.ledger/parquet/tmp/`。文件名使用完整小写 SHA-256，不再使用截断哈希。Transform 私有 Parquet 目录、分类临时目录和 `touch_index` 删除。

即时转换 CSV 等非 Parquet 会话产物仍写 `.ledger/sessions/<sessionId>/`。Run 数据库记录不保存整份大日志，加载时有界读取日志文件。Snapshot 元数据进入 SQLite，Snapshot 文件只保存根目录用户文件。

## 决策三：Conversation、Run、Connection、Catalog 与 Policy 全部 SQLite 单源化

- **Conversation 与审计**：`conversation_session`、`conversation_message`、`message_tool_call` 保存会话和消息；消息 ID 稳定，`(session_id, ordinal)` 唯一。`tool_call`、`context_record` 及上下文明细保存审计，并关联会话、消息、Run／TaskRun 和授权。会话创建、加载、列表、重命名、置顶和消息追加均走 SQLite；工具结果消息、调用审计和产生的永久授权在同一事务提交。TraceGraph 是 SQL 投影，不再扫描 JSONL。
- **Run**：`run`、`run_artifact`、`run_verification` 以及规则快照、规则结果、依赖和 Snapshot 元数据表保存运行状态；产物 `(run_id, path)` 唯一。文件系统只留运行日志和 Snapshot 文件。
- **Run 与 TaskRun 独立**：`run` 与 `task_run` 是不同聚合，分别承载容器运行与 DAG 任务执行／sink 交付；二者可以建立引用，但不得合并表、状态机或所有权。
- **Connection／Catalog**：连接注册只写 `connection`；`connection_catalog`、`connection_resource` 保存 catalog/resource 快照和资源结构，`(connection_id, resource)` 唯一。discover 事务化替换对应连接的快照，内存对象只能是从数据库加载的缓存。
- **Policy**：项目策略和项目／连接授权进入 SQLite 表，以完整授权键建立唯一约束；加载、授权、撤销和运行时 `authorize` 共用数据库真相。凭证仍只放系统钥匙串，不进入项目数据库或内容目录。

成功／失败状态与结果字段的合法组合由 CHECK、外键和 Rust 类型共同闭合。审计、上下文和运行规则快照等不可变记录禁止更新或删除。

## 决策四：Imported、Script 与 Generated 使用不可变内容版本

- **ImportedFile**：`imported_file` 保存 ID、原始文件名、内容哈希、大小、格式和导入时间。`DatasetRef` 使用 ImportedFile 身份与哈希，不再把导入文件表示为工作区相对路径；`ProjectFile` 不再同时承担导入文件与工作区文件两种语义。
- **Script**：脚本记录保存内容哈希、语言、来源和创建时间，内容写入 `.ledger/scripts/<hash>.py`。修改产生新哈希和新版本，DAG 只引用脚本哈希；`PythonScript` 与 `PythonScriptFile` 在定稿时归一为同一脚本哈希引用契约。
- **GeneratedFile**：当前表以 `logical_path` 唯一，保存 `current_hash`、大小和来源；版本表以 `(logical_path, hash)` 唯一，记录来源会话／Run、创建时间和保留关系。Agent 文件工具只接受 Generated 逻辑相对路径，不接受物理 `objects/` 路径。
- **Generated 提交流程**：写 `generated/tmp/<runId>/` → 校验并计算哈希 → 原子写入 `objects/<hash>/<filename>` → 事务更新版本记录和当前指针 → 清暂存。新增、修改和删除统一登记；Run Artifact 与 Snapshot 引用明确版本，而不是可能被改指的当前路径。
- **恢复与回收**：Snapshot 以 `(logical_path, hash)` 列表固定 Generated 当前版本，恢复时同时还原根目录用户文件和 Generated 当前指针，不重写不可变历史内容。引用计数覆盖当前指针、Run、Snapshot、Diff、Transform 和其他数据集引用，只在最后引用消失后回收内容。

物理寻址由对应 catalog／store 内部完成，业务层只使用 ID、逻辑路径加哈希或 `DatasetRef`，不得自行拼接物理路径。Run 容器只挂载 Generated 暂存区为可写；Imported、Script、Parquet 和已提交 Generated versions 均只读。用户显式导出到项目外是独立操作，不自动在项目根生成文件。

## 决策五：Transform、Diff 与 Parquet 只交换哈希

`transform_run` 的字段调整为：

- 删除 **`result_ref`**，保留 `result_hash`；
- **`evidence_ref` 改为 `evidence_hash`**；
- `result_hash` 与 `evidence_hash` 均引用 `parquet(sha256)`；
- `result_hash`、`evidence_hash`、`semantic_hash` 登记后不可变；
- `review_counts` 不再作为可独立漂移的权威字段，改为查询投影。

`diff_run` 删除 **`result_ref`**，保留 `result_hash` 作为结果 Parquet 的内容引用；删除其他同类冗余物理路径字段。历史 Preview、血缘和保留检查按记录 ID 与哈希解析，不依赖已删除的路径。

Transform 在 staging 完成 `prepare_reviewable`，再写 result／evidence blob 并登记哈希。统一提交顺序为：验证内容与哈希 → 原子 rename → 事务登记索引和领域记录 → 清 staging；失败记录不产生成功产物，未引用 blob 被回收。Parquet catalog 独占 `ID／DatasetRef → 记录 → 哈希 → 路径 → 内容校验`。

## 决策六：Review 改为 `review_entry` 有序数据库日志

Review 的持久化由 `.ledger/transforms/<id>/reviews.jsonl` 改为 SQLite **`review_entry`**：

- 按 `(transform_id, sequence)` 追加并排序，保存 `result_hash`；
- 复合外键保证条目属于对应 Transform 结果版本；
- 动作校验与批量条目插入在同一事务完成；
- 完整条目按 sequence 读取并派生行状态，`review_counts` 由查询派生；
- Review 条目不可更新或删除；复核不改写结果 Parquet，不重算或更新 result／evidence／semantic 哈希。

ADR-040 的两阶段状态机、动作语义与 ADR-038 的下游复核门保持不变；本 ADR 只替换 Review 的权威存储和结果可变性细节。`.ledger/transforms/` 的生产读写删除。

## 实施与兼容边界

提升 `SCHEMA_VERSION`，沿用未上线阶段删库重建策略，不增加迁移脚本或旧格式回退。重新生成 IPC 类型绑定和 JSON Schema；IPC 命令的既有 canonical 名称不因存储替换而机械改名，但其 DTO 字段、返回投影和 secondary effects 必须按本 ADR 更新。开发期重置只清理失去引用的内部内容，不影响 commands、skills 和用户显式导出到项目外的文件。

本 ADR 与历史决策的具体关系如下：

| 历史 ADR | 被本 ADR 取代的持久化细节 | 继续有效的决策 |
|---|---|---|
| ADR-029 | `~/.ledger/projects/<path-hash>/ledger.db`、`LEDGER_HOME`、`project-path` sidecar、绝对路径哈希寻址，以及仍由 JSON／JSONL 承载项目状态的安排 | 每项目 SQLite、结构化元数据入库、Parquet 内容索引与 SQLx SQLite 例外 |
| ADR-032 | 截断哈希文件名、分散的类型目录和旧 staging 路径 | 最终 Parquet 统一内容寻址、Backup 引用统一 blob store |
| ADR-038 | `result_ref`、`evidence_ref`、`.ledger/transforms/` 私有副本、`reviews.jsonl`，以及复核改写结果 blob／指针的安排 | TransformResult 一等数据集、`transform_run` 单记录、证据要求与 Load 复核门 |
| ADR-040 | 决策四中从 `reviews.jsonl` 派生状态的存储方式 | 两阶段模型、五类动作、状态机、可复核列与下游门禁 |

历史 ADR 正文不改写；以本 ADR 和 naming registry 的目标映射作为当前持久化契约。
