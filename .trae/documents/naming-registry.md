# 公开实体所有权与边界命名注册表

- 日期：2026-12-03
- 代码锚点：`dev@2ec234c`（批 2a 提交后）
- 规范锚点：项目记忆 `Naming Convention（2026-12-03，R19 后结构版）`，含当日 `bundle-id` / `<scheme>` 修正
- 性质：当前实现的完整边界清单 + 目标映射评审；不是改名完成记录
- 范围：IPC、事件、模型工具、companion 协议、进程/OS 集成、持久化记录、工作区文件协议、跨边界公开实体。前端生成物只作为消费者，不作为独立事实源。

## 0. 读取规则与覆盖

### 0.1 字段口径

- `surface`：名字被独立消费的边界；同一名字在不同 surface 是不同注册项。
- `operation_kind`：`command`（主要状态转换或外部副作用）、`query`（投影读取）、`event`、`protocol`、`record`、`contract`。
- `axis`：`resource / system / capability / component / external`；OS 唯一标识是 `bundle-id`（`com.worldzhy.ledger`）；`ledger` 分别作为 bundle-name、deep link scheme、keychain service 的值，均不构成第六条轴。
- `owner`：主要状态转换或投影契约的业务所有者；不是返回 DTO、实现语言或传输机制。
- `secondary_effects`：主 owner 之外必须同步审计的写入或外部效果；没有则写 `—`。
- 下表中的“目标名”只有在本文件 §8 的对应前置条件关闭后才能实施；纯 wire 改名不得夹带行为变化。

### 0.2 机械全集

| 边界 | 当前数量 | 事实源 |
|---|---:|---|
| Tauri IPC | 72 | `src-tauri/src/lib.rs:201-274` 注册表，逐项与 `src/lib/bindings.ts:7-222` 对照 |
| 模型工具 | 12（11 个 chat-exposed） | `crates/ledger-agent-tools/src/tools/mod.rs:163-206`；`capability_tools()` 11 个（含 `TaskFinalizeTool` 与隐藏的 `ModelInferTool`）+ 条件注册的 `RunCommandTool` |
| Rust→前端事件 | 3 | `agent://event`、`oauth://deep-link`、`oauth://auth-expired` |
| connector-host 命令 | 7 | `crates/ledger-connector-protocol/src/protocol.rs:64-80` |
| tabular-engine 命令 | 3 | `crates/ledger-tabular-protocol/src/lib.rs:13-17` |
| SQLite 表 | 11 | `crates/ledger-db/src/schema.sql:11-229` |
| `ledger-types` 公开类型声明 | 134 | 对 `crates/ledger-types/src/**/*.rs` 执行 `^pub (struct|enum|trait|type)` 扫描；按同一 owner/契约在 §1 分组，名称不省略 |
| 全 workspace 公开声明 | 327 项（322 个唯一短名） | 扫描 `crates/**/*.rs` 与 `src-tauri/**/*.rs` 的 `^pub (struct|enum|trait|type)`；§1 必须出现每个短名的精确反引号登记，同名类型按 crate 分别说明 |

明确排除：局部私有符号、测试 fixture 的临时文件名、第三方协议自身的标准字段、ADR 中已规划但代码不存在的独立存储结构。`AnalysisRecord` 已存在于代码并复用探索阶段 `task_run`，不是虚构的独立 `analysis` 表。

## 1. 公开实体所有权注册表

同一行共享完全相同的 axis、namespace、owner、surface 和 consumers；行列出全部实际公开名。概念名与 Rust 类型名不强制相同，但必须在这里显式对应。

### 1.1 resource / system 实体

| axis / namespace | owner | 公开实体（当前代码名） | surface / operation_kind | secondary_effects | 主要 consumers |
|---|---|---|---|---|---|
| system / app | 应用配置、managed state 与首屏组合投影 | `AppConfig`、`AppState`、`AppSnapshot`、`LanguagePreference`、`Locale`、`ProjectDirSummary`（仅作为 AppSnapshot 字段时） | `AppConfig`=应用 `config.json`；`AppState`=Tauri managed state（非 IPC DTO）；`AppSnapshot`=IPC 组合 DTO；public API / query | engine/self-check、当前项目与运行列表的组合读取 | `commands.rs`、`bindings.ts`、`api.ts`、首屏 |
| system / app | 跨资源溯源投影 | `TraceGraph`、`TraceNode`、`TraceEdge`、`TraceNodeKind`、`TraceEdgeKind` | IPC DTO、public API / query | 只读组合 tool call/run/analysis/artifact | `trace_graph`、`workbench::graph` |
| system / app | 跨资源引用与通用预览值对象 | `RecordRef`、`RecordKind`、`Initiator`、`ArtifactPreview`、`PreviewKind`、`TestOutcome` | IPC/tool DTO、public API / contract | 不拥有被引用聚合；具体操作仍归各资源 | data/analysis/project preview、connection/model test |
| resource / project | 项目工作区与文件投影 | `ProjectFile`、`ProjectDirSummary`（项目目录扫描本身）、`FileFingerprint`、概念实体 `Project`（无同名 Rust 类型） | IPC/tool DTO、workspace path、public API / command+query | `project_create` 写 AppConfig；文件工具写工具审计 | project commands、`project.read/write`、`imports/` |
| resource / task | Task 状态机与定稿 DAG | `TaskRow`、`TaskDto`、`RestoreTaskDto`、`TaskGraph`、`GraphValidationError`、`GraphEdge`、`GraphNode`、`ExtractNodeConfig`、`ConnectorSource`、`TransformNodeConfig`、`TransformSpec`、`LoadNodeConfig`、`InputPort`、`OutputPort`、`TaskParameter`、`TaskAnalysisSpec`、`FinalizedDag`、`DagGraphDto`、`DagNodeDto`、`DagEdgeDto` | IPC/tool DTO、SQLite `task`、public API / command+query | restore 模板读取 Backup；finalize 校验 Connection/Dataset；分析声明在运行时产生 AnalysisRecord | `task_*`、`task.finalize`、DAG editor |
| resource / task_run | 一次 DAG 任务执行及 sink 交付 | `TaskRunRow`、`TaskRunPhase`、`TaskRunDto`、`DeliverableRow`、`DeliverableDto`、`DagProgressDto`、`DagOutputDto`、`ExecutionMode`、`NodeOutput`、`DagState`、`WriteStrategy`、`ActivityKind`、`DeliverColumnMap`、`DeliverPlan`、`RowImpact`、`DeliverRecord`、`DeliverReconciliation`、`DeliverContext`、`DryRunOptions`、`SecondGateOutcome`、`ReconciliationOutcome`、`PreviewOutcome`、`PreviewSink` | IPC/companion DTO、SQLite `task_run*`, public API / command+query | 写 Backup/Parquet/Connection 目标；探索阶段行同时承载 AnalysisRecord | `task_run_*`、connector `deliver`、审批页 |
| resource / task_run | 保存任务执行的组合结果（与 DB row 不同，见 NRM-02） | `TaskRunOutcome` | public API / contract | 组合 RunRecord + 可选 AnalysisAttempt；不是 `TaskRunRow` 的序列化别名 | saved-task execution |
| resource / run | 容器运行记录与运行输入 | `RunRecord`、`RunRequest`、`RunObservation`、`Artifact`、`ArtifactChange`、`OutputStream`、`DependencyKind`、`DependencyInfo`、`NetworkPolicy`、`ResourceLimits`、`MountSpec`、`CheckStatus`、`CheckRuleResult`、`VerificationResult` | IPC/tool DTO、`.ledger/runs`、public API / command+query | 写 Snapshot、项目 artifacts、checks；task_id 只作引用，不把 RunRecord 归 task_run | `compute.run` 目标、run/trace views |
| resource / analysis | 项目定义分析结果与行复核 | `AnalysisRecord`、`AnalysisAttempt`、`AnalysisFlowRef`、`AnalysisInput`、`AnalysisStatus`、`RunContext`（`ledger_workspace::analysis::validate`）、`ReviewEntry`、`ReviewStatus`、`ReviewCounts` | IPC DTO、探索阶段 `task_run`、`.ledger/analyses`、public API / command+query | 写 Parquet、reviews.jsonl；与 Diff 同属结果族但 owner 不同；`reference` 表当前未接线 | `analysis_*` 目标 IPC、复核视图 |
| resource / data | Extraction / Dataset / Watermark | `BatchFile`、`ExtractionStatus`、`ExtractionRecord`、`ExtractionRow`、`ExtractionWatermark`、`ExtractionWatermarkRow`、`WatermarksFile`、`DatasetRef`、`ExtractionBatchSummary`、`ExtractParams` | IPC/tool/companion DTO、SQLite row、Parquet、public API / command+query | Connection 读取、task_run 关联、Parquet 写入；`reference` 表当前未接线 | `data.extract/batches/preview`、connector `extract` |
| resource / data | Diff 结果与哈希契约 | `DiffStatus`、`SchemaDeltaEntry`、`SchemaDelta`、`DiffCounts`、`DiffRecord`、`DiffRunRow`、`DiffAttempt`、`DiffParams`、`DiffOutcome`（后两者为 `ledger_workspace::diff` API）、`ChangeKind`、`DiffHashHeader`、`DiffHasher`、`DatasetHasher`、`EncodingError` | IPC/tool/companion DTO、SQLite row、Parquet、public API / command+query | 读取 Dataset/Query/Backup；写 Parquet；`reference` 表当前未接线；结果族身份不改变 data owner | `data.diff/diffs/preview_diff`、worker `diff` |
| resource / data | 本地 SQL 查询记录与安全检查 | `QueryInput`、`QueryStatus`、`QueryRecord`、`QueryRunRow`、`QueryAttempt`、`QueryParams`、`QueryOutcome`（`ledger_workspace::query`）、`SqlCheckResult` | IPC/companion DTO、SQLite `query_run` row、public API / command+query | 读取 DatasetRef、写 Parquet | IPC `data_query`、worker `query` |
| resource / data | Catalog 与逻辑数据契约 | `ResourceKind`、`Resource`、`Catalog`、`LogicalType`、`ColumnSchema`、`ScalarValue`、`WriteMode` | IPC/tool/companion DTO、持久化 schema、public API / contract | discover 写 `.ledger/connections/<id>/catalog.json`；Connection 是输入而非 Catalog owner | `data.discover/catalog`、extraction/query/diff |
| resource / backup | 写回前镜像与恢复输入 | `BackupRow`、`BackupRowDto` | IPC DTO、SQLite `backup`、Parquet / command+query | 由 task_run dry-run 产生；restore 模板读取后创建 Task | `backup_list`、`task_create_restore` |
| resource / connection | 外部连接配置与凭证引用 | `Connection`、`ConnectionKind`、`ConnectionTransport`、`ConnectionRow`、`ConnectionsFile` | IPC/companion DTO、`.ledger/connections.json`、SQLite `connection` / command+query | Keychain 写入/删除；discover/extract/query/deliver 读取 | `connection_*`、connector-host、credential store |
| resource / conversation | 会话、消息与上下文审计 | `ChatRole`、`ModelToolCall`、`ChatMessage`、`ConversationSession`、`ConversationSummary`、`DocumentSummary`、`ContextFileDetail`、`ContextRecord` | IPC DTO、`.ledger/sessions`、public API / command+query+event | model/tool calls、run/analysis 记录由各自 owner 写入 | `conversation_*`、`send_message` |
| resource / conversation | AgentEvent envelope 与审批/工具审计 | `AgentEvent`、`AgentEventKind`、`ApprovalRequest`、`ApprovalDecision`、`ApprovalAction`、`AuthorizationSource`、`ToolCategory`、`ToolStatus`、`ToolResult`、`ToolCallRecord`、`ColumnInfo` | event、IPC/tool DTO、JSONL / command+query+event | 永久授权写 Policy；工具执行可写任何登记的 secondary resource | `conversation://event` 目标、approval card、context/tool audit |
| resource / model | 模型端点与设置 | `ModelEndpoint`、`ModelEndpointView`、`ModelSettings` | IPC/tool DTO、应用级 `model.json` / command+query | Keychain credential；infer 写 ConversationSession/ContextRecord/ToolCallRecord | `model_*`、`model.infer` |
| resource / oauth | 登录流、AuthSession 与 TokenSet | `PendingAuth`、`Session`、`AuthSnapshot`、`StartLoginResult`、`AuthConfig`、`TokenSet`、`PkcePair`、`OAuthError`、`OAuthResult` | IPC/event/deep link/keychain、public API / command+query+event | 系统浏览器、provider token exchange/refresh/revoke | `oauth_*`、`ledger://oauth/callback` |
| resource / policy | 项目授权与上下文策略 | `PolicyGrant`、`PolicyAction`、`ConnectionGrant`、`SamplePolicy`、`ContextPolicy`、`ProjectPolicy`、`ConnectionKey` | IPC DTO、`.ledger/policy.json` / command+query | connection grant 引用 Connection fingerprint；审批决定追加 grant | `policy_*`、approval runtime |
| resource / policy | PromptCapability 设置投影 | `PromptCapabilitySource`、`PromptCapabilityKind`、`PromptCapabilityInput`、`PromptCapability`、`PromptCapabilities` | IPC DTO、commands/skills 文件 / command+query | kind=skill 时与 skill owner 共享同一文件，见 §8 NRM-06 | prompt capability settings、composer |
| resource / snapshot | 运行前工作区快照 | `SnapshotInfo`、`SnapshotGranularity`、`SnapshotUsage`、`SnapshotRequest` | IPC DTO、`.ledger/snapshots`、RunRecord 引用、public API / command+query | restore 写 Project 工作区；create/prune 由 Run 触发 | `snapshot_*`、snapshot lifecycle |
| resource / skill | Markdown 技能（无独立 `Skill` Rust 类型） | 概念实体 `Skill`；实际公开契约为 `skill.create` 与 `PromptCapabilityKind::Skill` | model tool、`.ledger/skills/<slug>/SKILL.md` / command | 同时出现在 Policy 的 PromptCapabilities 投影 | `skill.create`、composer、settings |

### 1.2 component / capability 公开契约

| axis / namespace | owner | 公开实体 | surface / operation_kind | consumers |
|---|---|---|---|---|
| component / agent-runtime | 会话运行时、run gate、容器引擎与自检 | `AgentRuntime`、`ApprovalGate`、`EventSink`、`TurnLocks`、`PreparedChecks`、`RunEnvironment`、`Prepared`、`Execution`、`ContainerExecution`、`Outcome`（`ledger_agent_runtime::container`）、`ImageOutcome`、`EngineKind`、`EngineCandidate`、`SelfCheckStep`、`SelfCheckReport`、`MinimalRunRequest`、`MinimalOutcome`、`AgentRuntimeError` | IPC/public API / command+contract | app engine settings、run execution、conversation runtime、Tauri runner adapters |
| component / agent-tools | 工具协议、授权计划与注册实现 | `TOOL_PROTOCOL`、`Tool`、`Registry`（`ledger_agent_tools::tools`）、`PreparedCall`、`PolicyScope`、`ToolPlan`、`ToolContext`、`ToolError`、`CommandRunner`、`ProjectReadTool`、`ProjectWriteTool`、`SkillCreateTool`、`TaskFinalizeTool`、`DbQueryTool`、`DataFetchTool`、`ModelInferTool`、`DataDiscoverTool`、`DataExtractTool`、`DataCallTool`、`DataDiffTool`、`RunCommandTool` | model tool/public API / contract+command | agent runtime、policy、prompt、Tauri engine adapter |
| component / agent-tools | 工具输入解码与模型传输 DTO | `DiffInput`、`RunInput`、`CallInput`、`DiscoverInput`、`ExtractInput`、`FetchInput`、`ReadInput`、`WriteInput`、`DbQueryInput`、`ChatRequest`、`ChatOutcome`、`ModelInferInput` | model tool/public API / contract | §3 对应工具与 agent runtime；业务 payload owner 按各工具及 resource/model 登记 |
| component / agent-context | 上下文装配与数据画像 API | `ContextError`、`ContextBundle`、`ProfileOptions`、`ColumnProfile`、`TableProfile` | public API / contract+query | agent runtime、project context；画像 payload owner=data |
| component / connector-host | 协议 envelope 与生命周期 | `PROTOCOL_VERSION`、`RequestEnvelope`、`Request`、`ResponseEnvelope`、`Response`、`CancelRequest`、`CancelResponse`、`HealthResponse`、`ConnectorError` | companion / protocol+command | connector client/runtime |
| component / connector-client | 宿主调用端口、连接解析与健康投影 | `ConnectorClient`、`HostHealth`、`ResolvedConnection`、`StdioConnectorClient`、`UnavailableConnectorClient` | public API / contract+query | agent tools、src-tauri connector adapter、runtime constructors |
| component / connector-runtime | 连接器实现端口与执行结果 | `ResolvedAuth`、`ExtractionRequest`、`ExtractOutcome`、`QueryRequest`（`ledger_connector_runtime::connector`）、`QueryOutcome`（`ledger_connector_runtime::connector`）、`DeliverRequest`（`ledger_connector_runtime::connector`）、`DeliverOutcome`、`CallToolRequest`（`ledger_connector_runtime::connector`）、`CallToolOutcome`、`QuerySink`、`WrittenQuery`、`RowStream`、`Connector`、`Registry`（`ledger_connector_runtime::registry`） | public API / contract+command+query | runtime dispatch、内建 connectors；payload owner=data/task_run/external MCP |
| component / connector-runtime | 内建 connector 实现 | `Http`、`McpSource`、`Postgres`、`S3`、`Snowflake`、`Sqlite` | public API / contract | connector registry；HTTP/MCP/PostgreSQL/S3/Snowflake/SQLite 外部标准词保留 |
| component / connector-host | Deliver 通道 | `DeliverMode`、`DeliverRequest`（`ledger_connector_protocol::protocol`）、`DeliverResponse` | companion / command；payload owner=task_run | task_run executor、writable connectors |
| component / connector-host | Discover/Extract/Query 通道 | `DiscoverRequest`、`DiscoverResponse`、`ExtractRequest`、`ExtractResponse`、`QueryRequest`（`ledger_connector_protocol::protocol`）、`QueryOutput`、`QueryMode`、`QueryResponse` | companion / command+query；payload owner=data | data tools/workbench |
| component / connector-host | MCP action 通道 | `CallToolRequest`（`ledger_connector_protocol::protocol`）、`CallToolResponse` | companion / command；外部 MCP 词保留 | `mcp.call` 目标工具 |
| component / tabular-engine | worker envelope 与命令 | `WorkerRequest`、`WorkerEnvelope`、`WorkerError` | companion / protocol | tabular client/engine |
| component / tabular-engine | Diff/Preview/Query payload | `WorkerDiffRequest`、`WorkerDiffResponse`、`WorkerPreviewRequest`、`WorkerQueryInput`、`WorkerQueryRequest`、`WorkerQueryResponse` | companion / command+query；payload owner=data 或 app preview | tabular client/engine |
| component / error-registry | 跨进程错误词源 | `ErrorCode`、`UnknownErrorCode`、`DbError`、`WorkspaceError`、`SettingsError`、`ConnectorClientError`、`CatalogError`、`GraphValidationError`、`EncodingError`、`DiffError`（`ledger_tabular_engine::diff`） | IPC/tool/companion/public API / contract | 各边界 adapter；serde wire 由 golden tests 锁定 |
| component / credentials | OS 凭证存取 | `CredentialStore`、`KeychainStore`、`MemoryStore` | keychain/public API / command+query | model/connection/oauth |
| component / transform-runner | DAG transform 容器注入端口 | `TransformKind`、`TransformRunRequest`、`TransformRunOutcome`、`TransformRunError`、`TransformRunner` | public API / contract+command | workspace executor、Tauri `TransformContainerRunner`；payload owner=data |
| component / file-reader | 文件读取与表头/坏行策略 | `Error`（`ledger_file_reader::Error`）、`BadRowPolicy`、`HeaderMode`、`ReadOptions`、`TableData` | public API / contract+query | project import、context/profile；表格 payload owner=data |
| component / parquet-io | Parquet 行读取与批次写入 API | `Row`（`ledger_parquet_io::Row`）、`ParquetIoError`、`BatchSummary`、`BatchSink` | public API / contract+command+query | workspace、connector/data adapters；payload owner=data |
| component / workspace | 跨资源工作区锁 | `ResourceLocks` | public API / contract | workbench commands、DAG/data 执行串行化 |
| component / store | SQLite/Parquet 存储公开 API | `ParquetStore`、`Result`（`ledger_db::Result<T>` 公开错误别名） | public API / contract | parquet catalog、各持久化 adapter |
| component / tauri-host | 宿主组合根与 adapter | `PendingApproval`、`PendingApprovals`、`TauriEvents`、`TauriApproval`、`ToolServices`、`RuntimePaths`、`EngineRunner`、`TransformContainerRunner`、`AppError`、`CommandResult` | public API / contract | src-tauri runtime；不把宿主机制泄漏为业务 namespace |

## 2. IPC 完整映射（72/72）

所有项 `surface=IPC`。`api.*` 是手写适配器消费者；`bindings.ts` 是生成消费者，改名时必须同步 handler、bindings、api 与实际 UI 调用。目标名遵循 namespace 前缀与 `task_run` 最长前缀；新增的 `get/list` 只用于当前缺少谓词的查询名。

### 2.1 app / project / analysis / snapshot（18）

| 当前名 → 目标名 | kind | 参数 → 返回 | axis / namespace / owner | secondary_effects | consumers |
|---|---|---|---|---|---|
| `app_snapshot` → `app_get_snapshot` | query | `()` → `AppSnapshot` | system / app / AppConfig 组合投影 | — | `api.snapshot` |
| `select_engine` → `app_select_engine` | command | `kind` → `AppSnapshot` | system / app / AppConfig.engine | 清 self-check；探测 agent-runtime | `api.selectEngine` |
| `prepare_environment` → `app_prepare_environment` | command | `()` → `AppSnapshot` | system / app / 环境准备投影 | 写 self-check、image/cache | `api.prepareEnvironment` |
| `open_project` → `app_open_project` | command | `projectDir` → `AppSnapshot` | system / app / 当前项目与最近项目 | 清 stale staging；读 self-check | `api.openProject` |
| `create_project` → `project_create` | command | `projectDir, example` → `AppSnapshot` | resource / project / Project | 写 AppConfig 当前/最近项目与 `.ledger/policy.json` | `api.createProject` |
| `clear_project` → `app_clear_project` | command | `()` → `AppSnapshot` | system / app / 当前项目选择 | — | `api.clearProject` |
| `remove_project` → `app_remove_project` | command | `path` → `AppSnapshot` | system / app / 最近项目列表 | 可同时清当前项目选择 | `api.removeProject` |
| `import_project_file` → `project_import_file` | command | `source` → `String` | resource / project / ProjectFile | 写 `imports/` | `api.importProjectFile` |
| `list_project_files` → `project_list_files` | query | `()` → `ProjectFile[]` | resource / project / ProjectFile 投影 | — | `api.listProjectFiles` |
| `read_artifact` → `project_read_artifact` | query | `path` → `ArtifactPreview` | resource / project / 项目内 artifact 预览 | — | `api.readArtifact` |
| `trace_graph` → `app_get_trace_graph` | query | `()` → `TraceGraph` | system / app / TraceGraph | — | `api.traceGraph` |
| `list_analyses` → `analysis_list` | query | `()` → `AnalysisRecord[]` | resource / analysis / AnalysisRecord | — | `api.listAnalyses` |
| `preview_analysis` → `analysis_preview` | query | `analysisId,status,limit` → `ArtifactPreview` | resource / analysis / 分析结果预览 | — | `api.previewAnalysis` |
| `review_analysis_rows` → `analysis_review_rows` | command | `analysisId,rowIds,action,note` → `AnalysisRecord` | resource / analysis / ReviewEntry + 结果行状态 | 写 Parquet `_review_status` 与 `reviews.jsonl` | `api.reviewAnalysisRows` |
| `list_review_entries` → `analysis_list_review_entries` | query | `analysisId` → `ReviewEntry[]` | resource / analysis / ReviewEntry | — | `api.listReviewEntries` |
| `restore_snapshot` → `snapshot_restore` | command | `runId` → `AppSnapshot` | resource / snapshot / SnapshotInfo | 写 Project 工作区；读 RunRecord | `api.restoreSnapshot` |
| `snapshot_usage` → `snapshot_get_usage` | query | `()` → `SnapshotUsage` | resource / snapshot / SnapshotUsage | — | `api.snapshotUsage` |
| `set_language` → `app_set_language` | command | `preference` → `AppSnapshot` | system / app / LanguagePreference/Locale | 写应用配置与运行时 locale | `api.setLanguage` |

### 2.2 conversation / model / connection / policy（24）

| 当前名 → 目标名 | kind | 参数 → 返回 | axis / namespace / owner | secondary_effects | consumers |
|---|---|---|---|---|---|
| `create_session` → `conversation_create` | command | `()` → `ConversationSession` | resource / conversation / ConversationSession | 写 session.json | `api.createSession` |
| `load_session` → `conversation_load` | query | `sessionId` → `ConversationSession` | resource / conversation / ConversationSession | — | `api.loadSession` |
| `context_records` → `conversation_list_context_records` | query | `sessionId` → `ContextRecord[]` | resource / conversation / ContextRecord | — | `api.contextRecords` |
| `prompt_capabilities` → `policy_list_prompt_capabilities` | query | `source` → `PromptCapabilities` | resource / policy / PromptCapabilities | — | `api.promptCapabilities` |
| `save_prompt_capability` → `policy_save_prompt_capability` | command | `input` → `PromptCapabilities` | resource / policy / PromptCapability | `previousSlug` 改名先写新定义再删旧定义；kind=skill 删除旧技能目录；与 Skill 共享文件 | `api.savePromptCapability` |
| `delete_prompt_capability` → `policy_delete_prompt_capability` | command | `kind,source,slug` → `PromptCapabilities` | resource / policy / PromptCapability | kind=skill 时删除整个技能目录；与 Skill 共享文件 | `api.deletePromptCapability` |
| `send_message` → `conversation_send_message` | command | `sessionId,text,skillIds` → `ConversationSession` | resource / conversation / Message/Turn | model/tool calls、Approval、Run/Data/Task 等按工具登记 | `api.sendMessage` |
| `resolve_approval` → `conversation_resolve_approval` | command | `sessionId,callId,action` → `null` | resource / conversation / ApprovalDecision | 继续工具调用；可写 PolicyGrant/ConnectionGrant | `api.resolveApproval` |
| `pending_approvals` → `conversation_list_pending_approvals` | query | `sessionId` → `ApprovalRequest[]` | resource / conversation / ApprovalRequest | — | `api.pendingApprovals` |
| `run_model_infer` → `model_infer` | command | `sessionId,endpointId,inputPath,instruction` → `ConversationSession` | resource / model / ModelEndpoint 推理 | 写 Conversation/Context/ToolCall/session artifact | `api.runModelInfer` |
| `model_settings` → `model_get_settings` | query | `()` → `ModelSettings` | resource / model / ModelSettings | — | `api.modelSettings` |
| `model_endpoint_views` → `model_list_endpoint_views` | query | `()` → `ModelEndpointView[]` | resource / model / ModelEndpointView | — | `api.modelEndpointViews` |
| `save_model_settings` → `model_save_settings` | command | `settings` → `ModelSettings` | resource / model / ModelSettings | 分配 credentialRef；不直接写 secret | `api.saveModelSettings` |
| `save_model_credential` → `model_save_credential` | command | `endpointId,apiKey` → `null` | resource / model / ModelCredentialRef | 写/删 Keychain | `api.saveModelCredential` |
| `model_key_hints` → `model_list_key_hints` | query | `()` → `Map<String,String>` | resource / model / credential hint 投影 | 读 Keychain，不返回原文 | `api.modelKeyHints` |
| `test_model` → `model_test` | command | `endpointId` → `TestOutcome` | resource / model / ModelEndpoint 探测 | 外部 HTTP 调用 | `api.testModel` |
| `connections` → `connection_list` | query | `()` → `Connection[]` | resource / connection / Connection | — | `api.connections` |
| `save_connection` → `connection_save` | command | `connection,credential` → `Connection[]` | resource / connection / Connection | 写 Keychain；校验 connector endpoint | `api.saveConnection` |
| `delete_connection` → `connection_delete` | command | `id` → `Connection[]` | resource / connection / Connection | 删 Keychain；保留 Backup 软引用 | `api.deleteConnection` |
| `test_connection` → `connection_test` | command | `id` → `TestOutcome` | resource / connection / Connection 探测 | SQL 连接执行 `SELECT 1`；S3/HTTP/Snowflake/MCP 调 `connector.discover` | `api.testConnection` |
| `project_policy` → `policy_get` | query | `()` → `ProjectPolicy` | resource / policy / ProjectPolicy | — | `api.projectPolicy` |
| `save_context_policy` → `policy_save_context` | command | `context` → `ProjectPolicy` | resource / policy / ContextPolicy | 保留既有 grants | `api.saveContextPolicy` |
| `revoke_grant` → `policy_revoke_grant` | command | `tool,target,category` → `ProjectPolicy` | resource / policy / PolicyGrant | — | `api.revokeGrant` |
| `revoke_connection_grant` → `policy_revoke_connection_grant` | command | `connectionId,resource,action` → `ProjectPolicy` | resource / policy / ConnectionGrant | 使 Connection fingerprint 授权失效 | `api.revokeConnectionGrant` |

### 2.3 data / task_run / backup / task / oauth（30）

| 当前名 → 目标名 | kind | 参数 → 返回 | axis / namespace / owner | secondary_effects | consumers |
|---|---|---|---|---|---|
| `data_catalog` → `data_get_catalog` | query | `connectionId` → `Catalog?` | resource / data / Catalog | — | `api.dataCatalog` |
| `data_discover` → `data_discover` | command | `connectionId` → `Catalog` | resource / data / Catalog | 外部元数据读取；写 catalog.json | `api.dataDiscover` |
| `data_extract` → `data_extract` | command | `connectionId,resource` → `ExtractionBatchSummary` | resource / data / ExtractionRecord | Watermark/Parquet 写入、Connection 读取；`reference` 表当前未接线 | `api.dataExtract` |
| `data_batches` → `data_list_batches` | query | `connectionId,resource` → `ExtractionBatchSummary[]` | resource / data / Extraction 投影 | — | `api.dataBatches` |
| `data_query` → **见 NRM-01** | command | `sql,inputs,maxRows` → `QueryAttempt` | resource / data / QueryRecord（本地 Dataset SQL） | 写 query_run 与 Parquet | `api.dataQuery` |
| `data_diff` → `data_diff` | command | `left,right,keyColumns` → `DiffAttempt` | resource / data / DiffRecord | 写 diff_run、Parquet；`reference` 表当前未接线 | `api.dataDiff` |
| `data_diffs` → `data_list_diffs` | query | `()` → `DiffRecord[]` | resource / data / DiffRecord | — | `api.dataDiffs` |
| `data_preview` → `data_preview` | query | `table` → `ArtifactPreview` | resource / data / Dataset 预览 | — | `api.dataPreview` |
| `data_preview_diff` → `data_preview_diff` | query | `diffId` → `ArtifactPreview` | resource / data / Diff 预览 | — | `api.dataPreviewDiff` |
| `data_delete_batch` → **见 NRM-08** | command | `connectionId,resource,extractionId` → `ExtractionBatchSummary[]` | resource / data / ExtractionRecord | 仅无共享引用时删物理 blob；不删 extraction DB 行，也不清 reference 表；返回保留记录投影 | `api.dataDeleteBatch` |
| `data_delete_diff` → **见 NRM-08** | command | `diffId` → `DiffRecord[]` | resource / data / DiffRecord | 删结果 blob；保留 diff_run；返回保留记录投影 | `api.dataDeleteDiff` |
| `task_run_list_pending` → `task_run_list_pending` | query | `()` → `TaskRunDto[]` | resource / task_run / awaiting_confirmation 投影 | — | `api.taskRunListPending` |
| `task_graph` → `task_get_graph` | query | `taskId` → `DagGraphDto?` | resource / task / TaskGraph | — | `api.taskGraph` |
| `task_run_start` → `task_run_start` | command | `taskId,mode` → `TaskRunDto` | resource / task_run / TaskRun 状态机 | Extraction/Parquet/Backup/Connection 写入 | `api.taskRunStart` |
| `task_run_next` → `task_run_next` | command | `taskRunId` → `TaskRunDto` | resource / task_run / DagState | 同 DAG 节点副作用 | `api.taskRunNext` |
| `task_run_abort` → `task_run_abort` | command | `taskRunId` → `TaskRunDto` | resource / task_run / TaskRun 状态机 | 取消 deliverables | `api.taskRunAbort` |
| `task_run_preview` → `task_run_preview` | command | `taskId` → `TaskRunDto` | resource / task_run / dry-run + RowImpact | Extraction/Backup/Parquet；不写目标表 | `api.taskRunPreview` |
| `task_run_approve` → `task_run_approve` | command | `taskRunId,nodeId,plan,approvedRowImpact` → `TaskRunDto` | resource / task_run / Deliverable 审批 | 冻结 DeliverPlan/RowImpact | `api.taskRunApprove` |
| `task_run_cancel` → `task_run_cancel` | command | `taskRunId` → `TaskRunDto` | resource / task_run / TaskRun 状态机 | 取消 deliverables | `api.taskRunCancel` |
| `list_task_runs_by_task` → `task_run_list_by_task` | query | `taskId` → `TaskRunDto[]` | resource / task_run / TaskRun 历史投影 | — | `api.listTaskRunsByTask` |
| `restore_create_task` → `task_create_restore` | command | `backupId,connectionId` → `RestoreTaskDto` | resource / task / Task + TaskGraph | 读 Backup；任务直接 finalize 为 deliverable | `api.restoreCreateTask` |
| `backup_list` → `backup_list` | query | `()` → `BackupRowDto[]` | resource / backup / BackupRecord | — | `api.backupList` |
| `create_task` → `task_create` | command | `name,sessionId,template` → `TaskDto` | resource / task / Task | 记录 Conversation 来源；不是模型工具 | `api.createTask` |
| `list_tasks` → `task_list` | query | `()` → `TaskDto[]` | resource / task / Task | — | `api.listTasks` |
| `update_task_status` → `task_update_status` | command | `taskId,target` → `TaskDto` | resource / task / Task 状态机 | — | `api.updateTaskStatus` |
| `delete_task` → `task_delete` | command | `taskId` → `null` | resource / task / Task | DB 约束处理关联记录 | `api.deleteTask` |
| `oauth_start_login` → `oauth_start_login` | command | `()` → `StartLoginResult` | resource / oauth / PendingAuth | 写内存 PKCE/state；前端打开系统浏览器 | `api.oauthStartLogin` |
| `oauth_handle_callback` → `oauth_handle_callback` | command | `deepLinkUrl` → `AuthSnapshot` | resource / oauth / AuthSession/TokenSet | provider exchange；写 Keychain 与 Session；当前另发 `oauth://deep-link` payload=`done`，见 NRM-09 | `api.oauthHandleCallback` |
| `oauth_status` → `oauth_get_status` | query | `()` → `AuthSnapshot` | resource / oauth / AuthSnapshot | 读 Keychain；可触发状态镜像同步 | `api.oauthStatus` |
| `oauth_logout` → `oauth_logout` | command | `()` → `null` | resource / oauth / TokenSet/AuthSession | provider revoke；清 Keychain/Session | `api.oauthLogout` |

计数复核：18 + 24 + 30 = 72。`task_create` 是 IPC command，不是 Registry 中的 `task.create` 模型工具；两者不得因词形相近而虚构跨面等价关系。

## 3. 模型工具完整映射（12/12）

所有项 `surface=model-tool`。wire 规则为 canonical 的 `.` → `_`；chat-exposed 工具才进入模型 schema。策略消费者包括 `PreparedCall.tool`、永久 grant、审批卡、`ToolCallRecord`、prompt/schema、测试与 transcript。

| canonical → wire | chat | 输入 | kind / axis / namespace / owner | secondary_effects | 目标映射与消费者 |
|---|---|---|---|---|---|
| `project.read` → `project_read` | 是 | `path` | query / resource / project / ProjectFile | ToolCallRecord | 不变；system prompt、policy、audit |
| `project.write` → `project_write` | 是 | `path,content,overwrite` | command / resource / project / ProjectFile | 工作区写入、ToolCallRecord | 不变；system prompt、policy、audit |
| `skill.create` → `skill_create` | 是 | `source,slug,name,description,content` | command / resource / skill / Skill | 写 PromptCapabilities 投影、ToolCallRecord | 不变；system prompt、composer、settings |
| `task.finalize` → `task_finalize` | 是 | schema=`taskId,dag`；Rust 解码=`taskId,graph` | command / resource / task / Task+TaskGraph | 状态 exploring→deliverable；校验 Connection/Dataset、ToolCallRecord | 不变；孤儿描述见 NRM-03，`dag`/`graph` 冲突见 NRM-04 |
| `db.query` → `db_query` | 是 | `connectionId,sql,params,maxRows` | command / resource / data / 外部 Connection SQL + session artifact | Connection 读取、CSV/Parquet 临时产物、ToolCallRecord | **NRM-01 关闭后再定**；R18 预定 `data.query` 与 IPC 本地 QueryRecord 不是同一操作 |
| `data.fetch` → `data_fetch` | 是 | `method,url,headers,bodyPath,maxBytes`（Rust 另收 `outputName`） | command / capability / http / 通用 HTTP 通道 | 外部 HTTP、Conversation session artifact、ToolCallRecord | `http.fetch` → `http_fetch`；同步 prompt/schema/audit/grants/labels；schema 缺字段见 NRM-04 |
| `model.infer` → `model_infer` | **否** | `endpointId,inputPath,instruction,outputSchema,maxBytes` | command / resource / model / ModelEndpoint | 外部推理、Conversation/Context/ToolCall/session artifact | 不变；只经 IPC `model_infer` 显式入口 |
| `data.discover` → `data_discover` | 是 | `connectionId` | command / resource / data / Catalog | Connection 读取、catalog.json、ToolCallRecord | 不变 |
| `data.extract` → `data_extract` | 是 | `connectionId,resource,watermark,retryOf` | command / resource / data / ExtractionRecord | Watermark/Parquet、ToolCallRecord；`reference` 表当前未接线 | 不变；路径描述按 NRM-03 修正 |
| `data.call` → `data_call` | 是 | `connectionId,name,arguments` | command / capability / mcp / 通用 MCP action 通道 | 外部动作、session artifact、ToolCallRecord；`permanent_allowed=false`，不写新永久 Connection grant | `mcp.call` → `mcp_call`；同步 policy/audit/labels/tests |
| `data.diff` → `data_diff` | 是 | `left,right,keyColumns,retryOf` | command / resource / data / DiffRecord | diff_run、Parquet、ToolCallRecord；`reference` 表当前未接线 | 不变；路径描述按 NRM-03 修正 |
| `container.run` → `container_run` | 是 | `command,network` | command / capability / compute / 通用工作区执行通道 | RunRecord、Snapshot、Project artifacts、checks、ToolCallRecord | `compute.run` → `compute_run`；同步 prompt/audit/grants/labels/tests |

工具纯改名还必须同步前端展示查表：`src/i18n/en.ts:796-805`、`src/i18n/zh.ts:772-781` 以 canonical 名为字典键，`src/lib/labels.ts:99-101` 的 `toolLabel` 直接用 `dict.tools[tool]` 查询；它们不是可忽略的文案。

当前 12 个 canonical 与 12 个 wire 均可逐项区分，模型 chat 面为 11 个；`model.infer` 保留在 Registry 但不发送给会话模型。改名后的 `data_query / http_fetch / mcp_call / compute_run` 与既有工具 wire 不冲突。现有测试只证明部分 wire 可逆，没有显式断言 canonical/wire 集合唯一，需按 NRM-07 补门禁。

## 4. 事件与 deep link

| 当前名 → 目标名 | surface / kind | axis / namespace / owner | payload | secondary_effects | consumers |
|---|---|---|---|---|---|
| `agent://event` → `conversation://event` | event / event | resource / conversation / AgentEvent envelope | `AgentEvent{kind,sessionId,...}` | 前端 transcript/approval/tool views | `src-tauri/src/agent.rs:15-32` → `use-conversation.ts:20,113-127` |
| `oauth://deep-link` → **先关闭 NRM-09** | event / event | resource / oauth / PendingAuth+AuthSession | 两个生产者分别发送 deep-link URL string 与完成标记 `done` | URL 触发 `oauth_handle_callback`；callback 又发 `done`，前端会把 `done` 当 URL 再次调用 callback | `lib.rs:171-179`、`oauth.rs:203-205` → `login-page.tsx:112-120` |
| `oauth://auth-expired` → 不变 | event / event | resource / oauth / AuthSession | reason string | 前端退出登录态 | `oauth.rs:38` → `App.tsx:52-71` |
| `ledger://oauth/callback` → 不变 | OS deep link / command | `scheme=ledger` + resource / oauth / callback | `code,state` query | 换 token、写 Keychain | `tauri.conf.json:36-41`、`oauth.rs:26-38,123-129` |

`ledger://oauth/callback` 是 OS→应用入口，不是 Rust→前端 event；`oauth://deep-link` 是后者，二者不能合并登记。

## 5. Companion 协议映射

### 5.1 connector-host（JSON Lines，version=1）

| command wire | kind | component owner | payload / resource owner | secondary_effects | consumers |
|---|---|---|---|---|---|
| `discover` | query | connector-host | `DiscoverRequest` → `Catalog` / data | 外部元数据读取 | `ConnectorClient.discover` |
| `extract` | command | connector-host | `ExtractRequest` → `ExtractResponse` / data.Extraction | 写 staging Parquet、外部读取 | `ConnectorClient.extract` |
| `query` | query | connector-host | `QueryRequest/Output` → `QueryResponse` / data 外部 SQL | 写 preview/materialized Parquet | `ConnectorClient.query` |
| `deliver` | command | connector-host | `DeliverRequest/Mode` → `DeliverResponse` / task_run | 外部写、Backup/dry-run | task_run executor |
| `callTool` | command | connector-host | `CallToolRequest` → `CallToolResponse` / external MCP | 外部动作 | `mcp.call` 目标工具 |
| `health` | query | connector-host | `HealthResponse` / component | — | startup/probe |
| `cancel` | command | connector-host | `CancelRequest` → `CancelResponse` / component | 中止在途请求 | client cancellation |

Envelope：`RequestEnvelope{version,requestId,deadlineMs,sessionId,toolCallId,command,payload}`；`ResponseEnvelope{status,version,requestId,body|error}`。`ConnectorError` 使用统一 `ErrorCode`。当前 serde 闭合枚举已把 component 所有权固定在协议注册项中，不要求给每个 wire verb 机械加 `connector-host.` 前缀；若未来要改文法，须另立 companion 格式决策，不能套用 IPC 规则。

### 5.2 tabular-engine（单请求/单响应 JSON）

| command wire | kind | component owner | payload / resource owner | consumers |
|---|---|---|---|---|
| `diff` | command | tabular-engine | `WorkerDiffRequest/Response` / data.Diff | `ledger-tabular-client`、data.diff |
| `preview` | query | tabular-engine | `WorkerPreviewRequest` → bounded rows / app.ArtifactPreview | data/analysis preview |
| `query` | command | tabular-engine | `WorkerQueryRequest/Response` / data.QueryRecord | 本地 IPC data query |

公共错误为 `WorkerError{code,message}`，envelope 为 `WorkerEnvelope::{Succeeded,Failed}`。该进程没有自定义 CLI 子命令；stdin/stdout 协议就是公开入口。

### 5.3 container / transform

- `compute.run` 目标工具通过 `CommandRunner` 调用 Docker/Podman CLI；`docker` / `podman` 是 external 标准词，容器名 `ledger-run-<runId>`、镜像 `ledger-base:dev`、标签 `dev.ledger.revision` 归 component/agent-runtime。
- DAG transform 的宿主→runner 入口是 `/work/manifest.json` 与 `query.sql`/`script.py`；`executor.rs` 写源码和 manifest，`TransformContainerRunner` 以空 env 启动镜像内 `/usr/local/bin/ledger-transform-runner.py`。仅 Python 分支由 `transform_runner.py` 设置 `LEDGER_INPUT_PATH`、`LEDGER_INPUT_PATHS`、`LEDGER_OUTPUT_PATH`，供 agent 生成的 Python 脚本读取；SQL 走 manifest，不使用这三个变量。owner=component/transform-runner，运行时由 agent-runtime 执行，payload owner=data。
- `MinimalRunRequest/Outcome` 是 component API，不另造 RunRecord；完整 `compute.run` 才写 run/snapshot/check 记录。

## 6. 持久化与工作区文件注册表

### 6.1 SQLite（`~/.ledger/projects/<project-dir-name>/ledger.db`，`LEDGER_HOME` 可覆盖根）

| table | owner | 公开字段契约（全部列） | secondary_effects / consumers |
|---|---|---|---|
| `connection` | connection | `connection_id,label,kind,config,created_at,updated_at` | extraction FK、连接配置镜像 |
| `extraction_watermark` | data | `connection_id,resource,watermark,updated_at,last_extraction_id` | connection FK、extract |
| `extraction` | data | `extraction_id,connection_id,resource,write_mode,status,primary_key,schema,row_count,bytes,file_hash,rows_hash,watermark_before,watermark_after,initiated_by,retry_of,task_run_id,started_at,finished_at,files` | connection/parquet/task_run 引用 |
| `parquet` | data（统一物理 blob 索引） | `sha256,size_bytes,row_count,created_at,ref_count` | analysis/backup/task_run/diff/query/extraction 共用；组件实现为 parquet-catalog |
| `reference` | data（预留跨资源引用索引） | `id,source_type,source_id,target_type,target_id` | schema 已创建但当前无读写 consumer；删除/保留检查实际遍历业务记录，不能登记为现行完整性机制；见 NRM-10 |
| `diff_run` | data | `diff_id,left,right,key_columns,schema_delta,counts,result_ref,result_hash,output_hash,status,error_code,initiated_by,retry_of,started_at,finished_at` | parquet、data.diff；`reference` 表当前未接线 |
| `query_run` | data | `query_id,sql,inputs,max_rows,status,schema,row_count,bytes,result_ref,result_hash,error_code,initiated_by,started_at,finished_at` | parquet、local dataset SQL |
| `task` | task | `task_id,name,command,network,origin_run_id,analysis_spec,dag,status,created_at` | run/conversation/analysis 声明引用 |
| `task_run` | task_run | `task_run_id,task_id,phase,status,inputs,initiated_by,retry_of,started_at,finished_at,error_code,flow_name,script_hash,param_hash,requires_review,result_ref,result_hash,schema,row_count,semantic_hash,evidence_ref,evidence_hash,review_counts,plan,approved_row_impact,rerun_row_impact,second_gate_passed,written_rows,reconciliation,dag_state,source_ref` | phase=exploring 时承载 AnalysisRecord；deliverable 时关联 Backup/Parquet/Connection |
| `task_run_deliverable` | task_run | `task_run_id,node_id,status,plan,rows_path,approved_row_impact,rerun_row_impact,second_gate_passed,written_rows,reconciliation,error_code,started_at,finished_at` | task_run FK、sink approval/execution |
| `backup` | backup | `backup_id,file_hash,rows_hash,task_run_id,target_table,connection_id,started_at,finished_at` | parquet/task_run FK；connection 软引用 |

 schema 当前 `SCHEMA_VERSION=3`；未上线阶段版本不匹配会删库重建，不为 wire/表名改名增加兼容层。

### 6.2 文件、目录与保留列

| 当前名字 | surface / kind | owner | consumers / secondary_effects |
|---|---|---|---|
| `imports/<file>` | workspace path / record | project | `project_import_file`、project.read、context scan |
| `ledger.checks.json` | workspace file / contract | run | run prepare；复制为 run 目录 `checks.json` |
| `.ledger/policy.json` | workspace file / record | policy | policy IPC、approval grants；`POLICY_VERSION` 当前 4，工具改名后目标 5 |
| `.ledger/connections.json` | workspace file / record | connection | connection IPC、credentialRef |
| 应用配置目录 `config.json` | application file / record | app.AppConfig | 当前/最近项目、engine、language；由 `src-tauri/src/storage.rs` 读写 |
| 应用配置目录 `self-check.json` | application file / record | app 组合持久化；payload=agent-runtime.SelfCheckReport | prepare/select engine、首屏自检读取；可清除重建 |
| 应用配置目录 `model.json` | application file / record | model | model IPC、infer/test；不是现行项目 `.ledger/model.json` |
| `.ledger/connections/<id>/catalog.json` | workspace file / record | data.Catalog | data.discover/catalog/extract；Connection 为输入 |
| `.ledger/sessions/<id>/session.json` | workspace file / record | conversation | create/load/send session |
| `.ledger/sessions/<id>/tool-calls.jsonl` | workspace file / record | conversation.ToolCallRecord | 全工具审计、trace graph |
| `.ledger/sessions/<id>/context.jsonl` | workspace file / record | conversation.ContextRecord | model context audit、context IPC |
| `.ledger/sessions/<id>/artifacts/<callId>/...` | workspace path / record | conversation envelope；具体 payload 归对应资源 | query/fetch/mcp/infer 等工具产物 |
| `.ledger/runs/<runId>/{run.json,stdout.log,stderr.log,checks.json}` | workspace path / record | run | compute 执行、trace、snapshot restore；依赖流程可选写 `deps-lock.log`、`deps-install.log` |
| `.ledger/snapshots/<runId>/` | workspace path / record | snapshot | run create/prune、snapshot restore；写 Project |
| `.ledger/analyses/<id>/{result.parquet,evidence.parquet,reviews.jsonl}` | workspace path / record | analysis | analysis register/preview/review；记录本体在 task_run |
| `_review_status`、`_row_id` | Parquet reserved columns / contract | analysis | review 行状态与稳定行引用 |
| `_change_type` | Parquet reserved column / contract | data.Diff | diff result；`ChangeKind` 词源 |
| `.ledger/parquet/<hash>.parquet` | workspace path / record | data（物理 blob） | extraction/diff/query/analysis/backup 共同引用 |
| `.ledger/tmp/{extractions,diffs,queries}/<id>/...` | workspace path / record | data 各对应聚合 | staging commit 后进入 `.ledger/parquet` |
| `<project>/tmp/dag/<taskRunId>/<nodeId>/{query.sql\|script.py,manifest.json,status.json,stdout.log,stderr.log,output.parquet}` | workspace path / contract | transform-runner；payload=data | SQL/Python 二选一源码文件；executor 写源码+manifest，容器写 status/output，Tauri runner 写 stdout/stderr；实际根不是 `.ledger/tmp` |
| `.ledger/deliver-pending/<id>.json` | legacy/defensive workspace path | task_run | 仅有路径构造与存在性检查，无当前 producer；现行审批状态在 `task_run_deliverable`，见 NRM-10 |
| `.ledger/commands/<slug>.md` | workspace file / record | policy.PromptCapability | settings/composer |
| `.ledger/skills/<slug>/SKILL.md` | workspace file / record | skill；policy 投影为 secondary | skill.create、settings/composer |
| 全局配置 `commands/`、`skills/` | workspace file / record | policy / skill 同上 | global PromptCapability |

`.ledger/extractions` 与 `.ledger/diffs/<id>/result.parquet` 不再是当前统一存储的事实路径；仍残留在工具 schema/prepare/system prompt 中，按 NRM-03 处理，不能登记成第二套现行路径。

## 7. 进程与 OS 集成注册表

| 当前名 | surface / kind | axis / owner | consumers | 评审结论 |
|---|---|---|---|---|
| `ledger`（keychain service） | keychain / contract | component/credentials；service 名与 bundle-name 同值但独立登记 | `KeychainStore` | 保留 |
| `com.worldzhy.ledger` | OS bundle-id / contract | component/tauri-host | `src-tauri/tauri.conf.json:5`、签名/更新/Info.plist | OS 级唯一标识，永不变；不与 keychain service、scheme 合名 |
| `ledger`（`CFBundleName` / Tauri `productName`） | OS bundle-name / contract | component/tauri-host | `tauri.conf.json:3`、菜单栏/关于面板、`.app` 目录名 | 展示名，可本地化，不承担唯一性 |
| 动态 `credentialRef`（keychain account） | keychain / record | model 或 connection | model/connection credential IPC | 保留 opaque id，不加入业务前缀 |
| `nw-oauth-access-token` | keychain / record | oauth | oauth status/refresh/logout | 遗留 `nw-`，目标改 `oauth-access-token`；独立 OS 批 |
| `nw-oauth-refresh-token` | keychain / record | oauth | token refresh/revoke | 目标 `oauth-refresh-token` |
| `nw-oauth-scope` | keychain / record | oauth | status/token persist | 目标 `oauth-scope` |
| `nw-oauth-expires-at-ms` | keychain / record | oauth | expiry/refresh | 目标 `oauth-expires-at-ms` |
| `nw-oauth-account-id` | keychain / record | oauth | AuthSnapshot | 目标 `oauth-account-id` |
| `LEDGER_CONNECTOR_HOST_BIN` | env / contract | component/connector-host | connector client、E2E | 保留；binary 名差异见 NRM-05 |
| `LEDGER_QUERY_BIN` | env / contract | component/tabular-engine | tabular client、workbench tests | 目标 `LEDGER_TABULAR_ENGINE_BIN`，与 NRM-05 同批评审 |
| `LEDGER_PYPI_INDEX` | env / contract | component/agent-runtime | dependency assembly | 保留 |
| `LEDGER_INPUT_PATH` / `LEDGER_INPUT_PATHS` / `LEDGER_OUTPUT_PATH` | env / Python script protocol | component/transform-runner；payload=data | `transform_runner.py` 设置，agent 生成的 Python 脚本读取；SQL 与宿主 executor 不消费 | 保留 |
| `LEDGER_HOME` | env / contract | component/store | ledger-db root | 保留 |
| `LEDGER_EXPORT_BINDINGS` | env / build-only | component/registry | bindings export test、check-generated | 保留，非运行时面 |
| `LEDGER_TEST_POSTGRES_DSN` | env / test-only | external PostgreSQL + test registry | connector integration tests | 保留，非产品运行时面 |
| `LEDGER_QUERY_WORKER_FIXTURE` | env / test-only | component/tabular-engine | tabular client tests | 随 canonical component 统一时再改，非运行时面 |
| `binaries/ledger-connector-runtime` | externalBin / contract | component/connector-host | Tauri bundle、client lookup | 与 crate/runtime 角色一起评审，见 NRM-05 |
| `binaries/ledger-tabular-engine` | externalBin / contract | component/tabular-engine | Tauri bundle、client lookup | canonical component 采用 `tabular-engine`，不再用 query-worker 作同义别名 |
| `docker` / `podman` | CLI / external | external + agent-runtime | run/image/self-check | 保留外部标准词 |
| `ledger-run-<runId>` / `ledger-base:dev` / `dev.ledger.revision` | CLI/image contract | component/agent-runtime | container execution/image build | 保留 |
| `ledger-transform-<id>` | container name / contract | component/transform-runner | `TransformContainerRunner` | 保留；与 `ledger-run-<runId>` 分属不同执行入口 |
| `ledger-selfcheck-<id>-<step>` | container name / contract | component/agent-runtime | self-check probes | 保留 |
| `ledger-deps-{lock\|install}-<id>` | container name / contract | component/agent-runtime | dependency lock/install | 保留；对应 run 目录可选依赖日志 |
| `/usr/local/bin/ledger-transform-runner.py` | image entrypoint / contract | component/transform-runner | `images/base/Dockerfile`、`TransformContainerRunner` | 保留；与宿主源码 `images/base/transform_runner.py` 对应 |
| `HOME` / `USERPROFILE` | env / external | external OS | path expansion、ledger-db root | 不改外部标准词 |

## 8. 映射评审结论与执行门禁

**状态（2026-12-03 批次 A 后）**

| 条目 | 状态 | 证据 |
|---|---|---|
| NRM-03 | 已关闭 | `45fa6f6` |
| NRM-04a | 已关闭 | `63ed973` |
| NRM-04b | 已关闭 | `4284ff6`（保留能力，补进 schema） |
| NRM-07（测试部分） | 已关闭 | `dc6cff7` |
| NRM-09 | 已关闭 | `c788ac5` |
| NRM-01/02/05/08/10 | 待裁决 | — |

### NRM-01　`data.query` 目标存在跨面语义冲突，工具批暂停在这一项

- 模型 `db.query`：对配置的**外部 Connection**执行只读 SQL，写 session CSV artifact；不创建 `QueryRecord`（`primitive/data/query.rs:28-35,61-85,174-187`）。
- IPC `data_query`：对本地 `DatasetRef` 命名输入执行 DuckDB SQL，创建 `QueryRecord/QueryAttempt`、`query_run` 与统一 Parquet（`ledger-types/.../query.rs:34-68`、`schema.sql:96-113`）。
- 因此不能仅执行 R18 的 `db.query → data.query` 并宣称“一词一义”已成立。可选裁决：
  1. 保留 IPC `data_query` 给本地 QueryRecord，把模型工具改为 `connection.query`（外部连接读取），或
  2. 保留工具目标 `data.query`，把 IPC 改成带明确本地数据集对象的 `data_query_dataset`，并补 ADR 说明两个 query 契约。
- 在裁决前，其余 11 个工具映射可审阅，但不得单独提交包含 `db.query` 的批量改名。

### NRM-02　`TaskRunOutcome` 与 `TaskRunRow/TaskRunDto` 不是同一个持久化契约

- `TaskRunOutcome` 组合 `RunRecord + AnalysisAttempt`；`TaskRunRow/Dto` 是 SQLite DAG task_run 及其 sink 状态。
- 本注册表暂把二者都归 resource/task_run，并显式标注不同契约；不得把 `TaskRunOutcome` 机械改名成 `RunOutcome` 或把 `RunRecord` 并入 task_run。
- 若要统一“task run”概念，需先用 ADR addendum 决定 saved-task container execution 与 DAG task_run 的关系；这不是纯 rename。

### NRM-03　模型可见文字与前端消费者仍有孤儿工具名和旧存储路径

- `task.finalize` schema 用 “as returned by task.create” 描述 `taskId`，但 Registry 无 `task.create`；应引用 IPC 创建的任务 ID，不应暗示模型可调用该工具（`business/entity/finalize.rs:86-106`）。
- `src/features/conversation/use-conversation.ts:86-96` 在工具完成后检查 `record?.tool === "task.create"` 才刷新任务；实际工具名是 `task.finalize`。这是现行前端消费者，不是死文案，会导致 finalize 成功后任务列表不刷新；应修正判断并补回归测试。
- `data.extract` schema 仍写 `.ledger/extractions`，实际 prepare 与统一存储为 `.ledger/parquet`（`primitive/data/extract.rs:62,123`）。
- `data.diff` schema/prepare 与中英文 system prompt 仍写 `.ledger/diffs/...`，实际最终 blob 为 `.ledger/parquet/<hash>.parquet`（`business/orchestration/diff.rs:44,69`、`agent-runtime/src/agent.rs` 工具段落）。
- 未使用的 i18n `createTask*` 键仍含 `task_create`；当前 `composer.tsx:20-29` 只注册 create-skill，所以它们不是运行时 prompt。应删除死键及类型声明，或在未来真正启用前重新评审，不能把死键当作现行工具面。
- 这些修改会改变模型指令、前端行为或可见契约，必须分别带测试并与纯 rename 分开审查和提交。
- **已关闭（2026-12-03，`45fa6f6`）**：前端改为按 `task.finalize` 刷新任务并补 listener 级测试；`task.finalize` 的 `taskId` 描述不再引用 `task.create`；`extract`/`diff` schema 与中英文 prompt 路径改为 `.ledger/parquet`；删除未使用的 `createTask*` i18n 键。

### NRM-04　工具输入 schema 与 Rust 解码契约存在两处独立冲突

- `task.finalize` schema 宣告并要求 `taskId,dag`，`FinalizeTaskInput` 实际解码 `taskId,graph`（`business/entity/finalize.rs:17-23,85-106,116-118`）。按 schema 调用会缺 `graph`；先裁决唯一字段名，再同步 schema、decoder 与成功/失败回归测试。
- `FetchInput` 接受 `outputName`，schema properties 未声明它（`primitive/data/fetch.rs:20-33,126-153`）。先决定保留并公开还是删除解码字段，再提交契约修复与测试。
- 两项都是现行行为缺口；工具纯改名不得悄悄统一 `dag/graph` 或增删 `outputName`。
- **04b 取证更新（2026-12-03）**：`outputName` 不是无消费者的解码残留——ADR-007 第 87 行与 `m4-tools-and-conversation.md:178` 明确把它写成公开能力（会话产物目录内的扁平文件名），`fetch.rs` 有 `validate_output_name` 与 `output_names_stay_flat` 测试保护。因此“删除解码字段”会撤销一项已记录的 ADR 决定；若要删除须先以 ADR addendum supersede 该条。当前建议改为**保留能力并把 `outputName` 补进 schema properties**（原选项 A），待用户确认后提交。
- **已关闭（2026-12-03，`4284ff6`）**：复核确认 ADR-007 该条仍然成立——`artifact_file` 仍把产物放在每调用目录、`validate_output_name` 仍拒绝路径与父段，没有任何后续 ADR 取代它；缺失只在 schema 声明。已补 `outputName` 属性、把描述从“工作区文件”改为“会话产物”，并加“解码字段必须出现在 schema”回归测试。

### NRM-05　OS/component 词源尚未统一，不能混入 IPC 纯改名

- OAuth 五个 keychain account 使用 `nw-oauth-*`，与 keychain service=`ledger` 不一致；目标采用 service 内的 `oauth-*`。
- 同一 tabular 组件出现 `ledger-tabular-engine`、`LEDGER_QUERY_BIN`、`query worker` 三组词。注册表选定 canonical component=`tabular-engine`，建议 env 改 `LEDGER_TABULAR_ENGINE_BIN`。
- connector 同时出现 component 角色 `connector-host` 与 crate/binary `connector-runtime`。角色与实现 crate 可不同，但若要把 crate/binary 也统一为 `ledger-connector-host`，需单独决策；本注册表不擅自改 binary。

### NRM-06　Skill 与 PromptCapability 共享文件，必须保留双 owner 效果登记

- `skill.create` 主 owner=skill；settings 的 `policy_*_prompt_capability` 主 owner=policy；二者可读写同一份 `SKILL.md`。
- 这不是允许“同一聚合多重归属”的反例：前者是技能创建命令，后者是 PromptCapability 设置投影。注册表要求每次写操作登记另一侧为 secondary effect，CI 不得简单按文件路径断言唯一业务 owner。

### NRM-07　注册表门禁尚未实现，现有 wire 测试只覆盖 10/12 工具

- `wire_names_are_api_safe_and_reversible` 基于 `Registry::builtin()` 的 `chat_tools()`，只遍历 **10 个 chat schema**：不含条件注册的 `container.run`，也不含 Registry 内但 `chat_exposed=false` 的 `model.infer`（`tools/mod.rs:163-206,213-227,326-344`）。它不是 12/12 全集测试。
- 该测试只验证正则与反向解析可逆，没有显式断言完整 canonical 集合和 wire 集合 cardinality 相等且无重复。
- 后续门禁至少应覆盖：72 个 IPC 精确注册项、12 个工具 canonical/wire 唯一性、prompt/schema/emit/listen/bindings/i18n labels 一致性、生成物漂移、companion golden wire、SQLite/保留列词源、公开实体唯一 owner 与 secondary effects。
- CI 只保证实现符合本表；NRM-01/02/05/08/10 的业务语义仍需人评审，不能声称测试可自动推导 owner。
- **测试部分已关闭（2026-12-03，`dc6cff7`）**：新增 `wire_names_cover_every_registered_tool`，遍历 registry 本体断言 canonical/wire 无碰撞、可逆，并钉住 builtin 工具集；其余注册表门禁仍未实现。

### NRM-08　两个 delete IPC 实际是 blob 保留策略，不是聚合记录删除

- `delete_extraction` 只在无共享引用时删除物理 blob；不删除 extraction DB 行，也不清 `reference` 表（`ledger-parquet-catalog/src/listing.rs:89-148`）。handler 随后列出仍保留的批次记录（`src-tauri/src/data.rs:390-423`）。
- `delete_diff` 删除结果 blob 但保留 `diff_run`（`listing.rs:152-172`），handler 同样返回保留记录投影。
- 因此不能直接把 `data_delete_batch/data_delete_diff` 当成“删除记录”的纯改名映射。先裁决是保留行为并改成显式 blob/artifact 语义，还是另设真正删除记录的行为契约；任何行为变化都必须独立提交并带测试。

### NRM-09　`oauth://deep-link` 有两个生产者和两种 payload，现行消费者会重入 callback

- 深层链接入口在 `src-tauri/src/lib.rs:171-179` 发射 URL string；`oauth_handle_callback` 又在 `src-tauri/src/oauth.rs:203-205` 向同一事件发射 `"done"`。
- `login-page.tsx:112-120` 把每个 payload 都当 URL 并调用 `oauthHandleCallback`，所以 `"done"` 会触发第二次 callback；当前事件不是单一 URL、无副作用的完成通知契约。
- 先独立修复：删除冗余完成 emit，或把完成通知拆成不同事件；补“一个 URL 只处理一次、完成标记不再作为 URL”回归测试。不得把该行为修复藏进 `agent://event` 的纯改名批。
- **已关闭（2026-12-03，`c788ac5`）**：删除 `oauth_handle_callback` 的 `"done"` emit 及随之无用的 `AppHandle` 参数；前端只转发 callback 形态 payload；`login-page.test.tsx` 断言非 URL payload 不会触达 `oauthHandleCallback`。

### NRM-10　`reference` 与 `deliver-pending` 是未接线/防御性遗留，不是现行状态源

- SQLite `reference` 仅由 schema 创建，当前无读写 consumer；删除和 prune 的引用检查遍历 extraction/diff/query/analysis/backup 等业务记录。它只能登记为预留索引。
- `.ledger/deliver-pending/<id>.json` 只有路径构造和防御性存在性检查，没有当前 producer；DAG 审批状态已在 `task_run_deliverable`。它不能登记为现行 dry-run approval snapshot。
- 分别裁决删除遗留结构或正式接线；未上线无需兼容层，但移除/启用都是独立结构或行为变更，不能借路径/表名改名暗中完成。

### 建议执行顺序

1. **独立契约/行为修复**：NRM-03、NRM-04、NRM-09；按问题拆分提交并带回归测试，不夹带 wire rename。
2. **语义与遗留裁决**：NRM-01、NRM-02、NRM-05、NRM-08、NRM-10；用 ADR header pointer/addendum 落结论，结构清理或行为变更另行提交。
3. **工具纯改名**：在 NRM-01、NRM-04 关闭后一次覆盖 canonical、wire、PreparedCall、prompt、policy、audit、i18n labels、测试；`POLICY_VERSION` 4→5。其余工具按本表目标执行。
4. **IPC 纯改名**：在 NRM-08 关闭后按最终 72 项映射更新 Rust handler、生成 bindings、`api.ts`、UI 调用和契约测试；按 namespace 分批提交，生成物单独再生并验证。
5. **事件纯改名**：在 NRM-09 关闭后只改 `agent://event` → `conversation://event`，emit/listen/测试同提交；OAuth 事件按独立裁决执行。
6. **OS/component 批次**：keychain、env、externalBin/CLI、bundle identifier 分开评审与提交；未上线不做兼容 alias，但也不把这些变更伪装成无行为影响。
