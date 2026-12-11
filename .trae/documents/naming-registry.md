# 公开实体所有权与边界命名注册表

- 日期：2026-12-03
- 代码锚点：`dev@7a66d94`（NRM-13 / ADR-037 执行完成，2026-12-04）
- 规范锚点：ADR-036（域判据修订：数据工具按来源分域，解散 data 域；含 2026-12-03 §2 复核补记：IPC `data_*` 拆分 + 实现类型下沉）、ADR-037（ETL 词汇闭合：`analysis` 归入 `transform`，2026-12-04 已执行，见该 ADR 执行补记）、ADR-035（工具面命名轴，决策一/二/三已被 ADR-036 取代）、ADR-024（crate/组件词源）、ADR-026（OAuth keychain）、ADR-044（项目内唯一状态根与 SQLite／文件内容单源化，2026-12-09 已接受，目标映射见 §6.3）、项目记忆硬约束 L26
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
| 模型工具 | 13（12 个 chat-exposed + 隐藏 `model.infer`） | `crates/ledger-agent-tools/src/tools/mod.rs:163-206`；`capability_tools()` 12 个（含 `TaskFinalizeTool` 与隐藏的 `ModelInferTool`）+ 条件注册的 `ComputeRunTool` |
| Rust→前端事件 | 3 | `conversation://event`、`oauth://deep-link`、`oauth://auth-expired` |
| connector-host 命令 | 7 | `crates/ledger-connector-protocol/src/protocol.rs:64-80` |
| tabular-engine 命令 | 3 | `crates/ledger-tabular-protocol/src/lib.rs:13-17` |
| SQLite 表 | 10 | `crates/ledger-db/src/schema.sql:11-229` |
| `ledger-types` 公开类型声明 | 127 | 对 `crates/ledger-types/src/**/*.rs` 执行 `^pub (struct|enum|trait|type)` 扫描；按同一 owner/契约在 §1 分组，名称不省略 |
| 全 workspace 公开声明 | 322 项（316 个唯一短名） | 扫描 `crates/**/*.rs` 与 `src-tauri/**/*.rs` 的 `^pub (struct|enum|trait|type)`；§1 必须出现每个短名的精确反引号登记，同名类型按 crate 分别说明 |

明确排除：局部私有符号、测试 fixture 的临时文件名、第三方协议自身的标准字段、ADR 中已规划但代码不存在的独立存储结构。`TransformRecord` 有独立权威表 `transform_run`，不再复用探索阶段 `task_run`；`analysis` 一词已无代码落点。

## 1. 公开实体所有权注册表

同一行共享完全相同的 axis、namespace、owner、surface 和 consumers；行列出全部实际公开名。概念名与 Rust 类型名不强制相同，但必须在这里显式对应。

### 1.1 resource / system 实体

| axis / namespace | owner | 公开实体（当前代码名） | surface / operation_kind | secondary_effects | 主要 consumers |
|---|---|---|---|---|---|
| system / app | 应用配置、managed state 与首屏组合投影 | `AppConfig`、`AppState`、`AppSnapshot`、`LanguagePreference`、`Locale`、`ProjectDirSummary`（仅作为 AppSnapshot 字段时） | `AppConfig`=应用 `config.json`；`AppState`=Tauri managed state（非 IPC DTO）；`AppSnapshot`=IPC 组合 DTO；public API / query | engine/self-check、当前项目与运行列表的组合读取 | `commands.rs`、`bindings.ts`、`api.ts`、首屏 |
| system / app | 跨资源溯源投影 | `TraceGraph`、`TraceNode`、`TraceEdge`、`TraceNodeKind`、`TraceEdgeKind` | IPC DTO、public API / query | 只读组合 tool call/run/transform/artifact | `trace_graph`、`workbench::graph` |
| system / app | 跨资源引用与通用预览值对象 | `RecordRef`、`RecordKind`、`Initiator`、`ArtifactPreview`、`PreviewKind`、`TestOutcome` | IPC/tool DTO、public API / contract | 不拥有被引用聚合；具体操作仍归各资源 | dataset/transform/project preview、connection/model test |
| resource / project | 项目工作区与文件投影 | `ProjectFile`、`ProjectDirSummary`（项目目录扫描本身）、`FileFingerprint`、概念实体 `Project`（无同名 Rust 类型） | IPC/tool DTO、workspace path、public API / command+query | `project_create` 写 AppConfig；文件工具写工具审计 | project commands、`project.read/write`、`original/` |
| resource / task | Task 状态机、Markdown 描述与定稿 DAG | `TaskRow`、`TaskDto`、`RestoreTaskDto`、`TaskGraph`、`GraphValidationError`、`GraphEdge`、`GraphNode`、`ExtractNodeConfig`、`ConnectorSource`、`TransformNodeConfig`、`TransformSpec`、`LoadNodeConfig`、`InputPort`、`OutputPort`、`TaskParameter`、`FinalizedDag`、`DagGraphDto`、`DagNodeDto`、`DagEdgeDto` | IPC/tool DTO、SQLite `task`、public API / command+query | restore 模板读取 Backup；finalize 校验 Connection/Dataset；声明式变换在运行时产生 `TransformRecord`（kind=Declared） | `task_*`、`task.finalize`、DAG editor |
| resource / task_run | 一次 DAG 任务执行及 sink 交付 | `TaskRunRow`、`TaskRunPhase`、`TaskRunDto`、`DeliverableRow`、`DeliverableDto`、`DagProgressDto`、`DagOutputDto`、`ExecutionMode`、`NodeOutput`、`DagState`、`WriteStrategy`、`ActivityKind`、`DeliverColumnMap`、`DeliverPlan`、`RowImpact`、`DeliverRecord`、`DeliverReconciliation`、`DeliverContext`、`DryRunOptions`、`SecondGateOutcome`、`ReconciliationOutcome`、`PreviewOutcome`、`PreviewSink` | IPC/companion DTO、SQLite `task_run*`, public API / command+query | 写 Backup/Parquet/Connection 目标；变换记录在 `transform_run`，不再写入 `task_run` | `task_run_*`、connector `deliver`、审批页 |
| resource / run | 容器运行记录与运行输入 | `RunRecord`、`RunRequest`、`RunObservation`、`Artifact`、`ArtifactChange`、`OutputStream`、`DependencyKind`、`DependencyInfo`、`NetworkPolicy`、`ResourceLimits`、`MountSpec`、`CheckStatus`、`CheckRuleResult`、`VerificationResult` | IPC/tool DTO、`.ledger/runs`、public API / command+query | 写 Snapshot、项目 artifacts、checks；task_id 只作引用，不把 RunRecord 归 task_run | `compute.run` 目标、run/trace views |
| resource / transform | 不可变转换定义与 DAG 执行记录 | `TransformScript`、`ScriptLanguage`、`TransformRecord`、`TransformStatus`、`TransformInput`、`TransformAttempt`、`TransformFailure`、`RunContext`（`ledger_workspace::transform::validate`）、`ReviewEntry`、`ReviewStatus`、`ReviewCounts` | IPC DTO、SQLite `transform_script` / `transform_run`、`.ledger/scripts`、public API / command+query | 定义只读源码内容；执行写统一 Parquet 与完整 `taskId` / `parentRunId` / `nodeId` 归属；复核由 DAG 节点声明 | `transform_script_list` / `transform_script_read`、`transform_list` / `transform_preview` / `transform_review_rows` / `transform_list_review_entries`、DAG executor、复核视图 |
| resource / connection | Extraction / Watermark 记录 | `BatchFile`、`ExtractionStatus`、`ExtractionRecord`、`ExtractionRow`、`ExtractionWatermark`、`ExtractionWatermarkRow`、`WatermarksFile`、`ExtractionBatchSummary`、`ExtractParams` | IPC/tool/companion DTO、SQLite row、Parquet、public API / command+query | Connection 读取、task_run 关联、Parquet 写入；引用判断靠记录/冻结 DAG 扫描（不建 `reference` 表） | `connection.extract`、IPC `connection_extract` / `connection_list_batches` / `connection_delete_batch`、connector `extract` |
| resource / connection | Catalog 与逻辑数据契约 | `ResourceKind`、`Resource`、`Catalog`、`LogicalType`、`ColumnSchema`、`ScalarValue`、`WriteMode` | IPC/tool/companion DTO、持久化 schema、public API / contract | discover 写 `.ledger/connections/<id>/catalog.json`；Connection 是输入而非 Catalog owner | `connection.discover`、IPC `connection_get_catalog` / `connection_discover`、extraction/transform/diff |
| resource / dataset | 本地数据集句柄与对比契约 | `DatasetRef`、`SqlCheckResult` | IPC/companion DTO、Parquet、public API / command+query | 只读引用；产物归 `resource / transform`（变换）与 `resource / dataset`（Diff） | `dataset.schema`、`dataset.diff`、`dataset.preview`、DAG Transform 输入输出 |
| resource / dataset | Diff 结果与哈希契约 | `DiffStatus`、`SchemaDeltaEntry`、`SchemaDelta`、`DiffCounts`、`DiffRecord`、`DiffRunRow`、`DiffAttempt`、`DiffParams`、`DiffOutcome`（后两者为 `ledger_workspace::diff` API）、`ChangeKind`、`DiffHashHeader`、`DiffHasher`、`DatasetHasher`、`EncodingError` | IPC/tool/companion DTO、SQLite row、Parquet、public API / command+query | 读取 Dataset/Query/Backup；写 Parquet；引用判断靠记录/冻结 DAG 扫描（不建 `reference` 表） | `dataset.diff`、IPC `dataset_diff` / `dataset_list_diffs` / `dataset_preview_diff` / `dataset_delete_diff`、worker `diff` |
| resource / backup | 写回前镜像与恢复输入 | `BackupRow`、`BackupRowDto` | IPC DTO、SQLite `backup`、Parquet / command+query | 由 task_run dry-run 产生；restore 模板读取后创建 Task | `backup_list`、`task_create_restore` |
| resource / connection | 外部连接配置与凭证引用 | `Connection`、`ConnectionKind`、`ConnectionTransport`、`ConnectionRow`、`ConnectionsFile` | IPC/companion DTO、`.ledger/connections.json`、SQLite `connection` / command+query | Keychain 写入/删除；discover/extract/query/deliver 读取 | `connection_*`、connector-host、credential store |
| resource / conversation | 会话、消息与上下文审计 | `ChatRole`、`ModelToolCall`、`ChatMessage`、`ConversationSession`、`ConversationSummary`、`DocumentSummary`、`ContextFileDetail`、`ContextRecord` | IPC DTO、`.ledger/sessions`、public API / command+query+event | model/tool calls、run/transform 记录由各自 owner 写入 | `conversation_*` |
| resource / conversation | AgentEvent envelope 与审批/工具审计 | `AgentEvent`、`AgentEventKind`、`ApprovalRequest`、`ApprovalDecision`、`ApprovalAction`、`AuthorizationSource`（含 `automatic`）、`ToolCategory`、`ToolStatus`、`ToolResult`、`ToolCallRecord`、`ColumnInfo` | event、IPC/tool DTO、JSONL / command+query+event | 永久授权写 Policy；自动免审批工具记录 `AuthorizationSource::Automatic`；工具执行可写任何登记的 secondary resource | `conversation://event` 目标、approval card、context/tool audit |
| resource / model | 模型端点与设置 | `ModelEndpoint`、`ModelEndpointView`、`ModelSettings` | IPC/tool DTO、应用级 `model.json` / command+query | Keychain credential；infer 写 ConversationSession/ContextRecord/ToolCallRecord | `model_*`、`model.infer` |
| resource / oauth | 登录流、AuthSession 与 TokenSet | `PendingAuth`、`Session`、`AuthSnapshot`、`StartLoginResult`、`AuthConfig`、`TokenSet`、`PkcePair`、`OAuthError`、`OAuthResult` | IPC/event/deep link/keychain、public API / command+query+event | 系统浏览器、provider token exchange/refresh/revoke、`GET /account/me` 身份核验（唯一可信身份来源） | `oauth_*`、`ledger://oauth/callback` |
| resource / policy | 项目授权与上下文策略 | `PolicyGrant`、`PolicyAction`、`ConnectionGrant`、`SamplePolicy`、`ContextPolicy`、`ProjectPolicy`、`ConnectionKey` | IPC DTO、`.ledger/policy.json` / command+query | connection grant 引用 Connection fingerprint；审批决定追加 grant | `policy_*`、approval runtime |
| resource / policy | PromptCapability 设置投影 | `PromptCapabilitySource`、`PromptCapabilityKind`、`PromptCapabilityInput`、`PromptCapability`、`PromptCapabilities` | IPC DTO、commands/skills 文件 / command+query | kind=skill 时与 skill owner 共享同一文件，见 §8 NRM-06 | prompt capability settings、composer |
| resource / snapshot | 运行前工作区快照 | `SnapshotInfo`、`SnapshotGranularity`、`SnapshotUsage`、`SnapshotRequest` | IPC DTO、`.ledger/snapshots`、RunRecord 引用、public API / command+query | restore 写 Project 工作区；create/prune 由 Run 触发 | `snapshot_*`、snapshot lifecycle |
| resource / skill | Markdown 技能（无独立 `Skill` Rust 类型） | 概念实体 `Skill`；实际公开契约为 `skill.create` 与 `PromptCapabilityKind::Skill` | model tool、`.ledger/skills/<slug>/SKILL.md` / command | 同时出现在 Policy 的 PromptCapabilities 投影 | `skill.create`、composer、settings |

### 1.2 component / capability 公开契约

| axis / namespace | owner | 公开实体 | surface / operation_kind | consumers |
|---|---|---|---|---|
| component / agent-runtime | 会话运行时、run gate、容器引擎与自检 | `AgentRuntime`、`ApprovalGate`、`EventSink`、`TurnLocks`、`PreparedChecks`、`RunEnvironment`、`Prepared`、`Execution`、`ContainerExecution`、`Outcome`（`ledger_agent_runtime::container`）、`ImageOutcome`、`EngineKind`、`EngineCandidate`、`SelfCheckStep`、`SelfCheckReport`、`MinimalRunRequest`、`MinimalOutcome`、`AgentRuntimeError` | IPC/public API / command+contract | app engine settings、run execution、conversation runtime、Tauri runner adapters |
| component / agent-tools | 工具协议、授权计划与注册实现 | `TOOL_PROTOCOL`、`Tool`、`Registry`（`ledger_agent_tools::tools`）、`PreparedCall`、`PolicyScope`、`ToolPlan`、`ToolContext`、`ToolError`、`CommandRunner`、`ProjectReadTool`、`ProjectWriteTool`、`SkillCreateTool`、`TaskUpdateDescriptionTool`、`TaskFinalizeTool`、`ConnectionPreviewTool`、`HttpFetchTool`、`ModelInferTool`、`ConnectionDiscoverTool`、`ConnectionExtractTool`、`ConnectionCallTool`、`DatasetDiffTool`、`ComputeRunTool` | model tool/public API / contract+command | agent runtime、policy、prompt、Tauri engine adapter |
| component / agent-tools | 工具输入解码与模型传输 DTO | `DiffInput`、`RunInput`、`CallInput`、`DiscoverInput`、`ExtractInput`、`FetchInput`、`ReadInput`、`WriteInput`、`DbQueryInput`、`ChatRequest`、`ChatOutcome`、`ModelInferInput` | model tool/public API / contract | §3 对应工具与 agent runtime；业务 payload owner 按各工具及 resource/model 登记 |
| component / agent-context | 上下文装配与数据画像 API | `ContextError`、`ContextBundle`、`ProfileOptions`、`ColumnProfile`、`TableProfile` | public API / contract+query | agent runtime、project context；画像 payload owner=dataset |
| component / connector-host | 协议 envelope 与生命周期 | `PROTOCOL_VERSION`、`RequestEnvelope`、`Request`、`ResponseEnvelope`、`Response`、`CancelRequest`、`CancelResponse`、`HealthResponse`、`ConnectorError` | companion / protocol+command | connector client/runtime |
| component / connector-client | 宿主调用端口、连接解析与健康投影 | `ConnectorClient`、`HostHealth`、`ResolvedConnection`、`StdioConnectorClient`、`UnavailableConnectorClient` | public API / contract+query | agent tools、src-tauri connector adapter、runtime constructors |
| component / connector-runtime | 连接器实现端口与执行结果 | `ResolvedAuth`、`ExtractionRequest`、`ExtractOutcome`、`QueryRequest`（`ledger_connector_runtime::connector`）、`QueryOutcome`（`ledger_connector_runtime::connector`）、`DeliverRequest`（`ledger_connector_runtime::connector`）、`DeliverOutcome`、`CallToolRequest`（`ledger_connector_runtime::connector`）、`CallToolOutcome`、`QuerySink`、`WrittenQuery`、`RowStream`、`Connector`、`Registry`（`ledger_connector_runtime::registry`） | public API / contract+command+query | runtime dispatch、内建 connectors；payload owner=connection/dataset/task_run/external MCP |
| component / connector-runtime | 内建 connector 实现 | `Http`、`McpSource`、`Postgres`、`S3`、`Snowflake`、`Sqlite` | public API / contract | connector registry；HTTP/MCP/PostgreSQL/S3/Snowflake/SQLite 外部标准词保留 |
| component / connector-host | Deliver 通道 | `DeliverMode`、`DeliverRequest`（`ledger_connector_protocol::protocol`）、`DeliverResponse` | companion / command；payload owner=task_run | task_run executor、writable connectors |
| component / connector-host | Discover/Extract/Query 通道 | `DiscoverRequest`、`DiscoverResponse`、`ExtractRequest`、`ExtractResponse`、`QueryRequest`（`ledger_connector_protocol::protocol`）、`QueryOutput`、`QueryMode`、`QueryResponse` | companion / command+query；payload owner=connection（discover/extract）/dataset（query） | data tools/workbench |
| component / connector-host | MCP action 通道 | `CallToolRequest`（`ledger_connector_protocol::protocol`）、`CallToolResponse` | companion / command；外部 MCP 词保留 | `mcp.call` 目标工具 |
| component / tabular-engine | worker envelope 与命令 | `WorkerRequest`、`WorkerEnvelope`、`WorkerError` | companion / protocol | tabular client/engine |
| component / tabular-engine | Diff/Preview/Query payload | `WorkerDiffRequest`、`WorkerDiffResponse`、`WorkerPreviewRequest`、`WorkerQueryInput`、`WorkerQueryRequest`、`WorkerQueryResponse` | companion / command+query；payload owner=dataset 或 app preview | tabular client/engine |
| component / error-registry | 跨进程错误词源 | `ErrorCode`、`UnknownErrorCode`、`DbError`、`WorkspaceError`、`SettingsError`、`ConnectorClientError`、`CatalogError`、`GraphValidationError`、`EncodingError`、`DiffError`（`ledger_tabular_engine::diff`） | IPC/tool/companion/public API / contract | 各边界 adapter；serde wire 由 golden tests 锁定 |
| component / credentials | OS 凭证存取 | `CredentialStore`、`KeychainStore`、`MemoryStore` | keychain/public API / command+query | model/connection/oauth |
| component / transform-runner | DAG transform 容器注入端口 | `TransformKind`、`TransformRunRequest`、`TransformRunOutcome`、`TransformRunError`、`TransformRunner` | public API / contract+command | workspace executor、Tauri `TransformContainerRunner`；payload owner=dataset |
| component / file-reader | 文件读取与表头/坏行策略 | `Error`（`ledger_file_reader::Error`）、`BadRowPolicy`、`HeaderMode`、`ReadOptions`、`TableData` | public API / contract+query | project import、context/profile；表格 payload owner=dataset |
| component / parquet-io | Parquet 行读取与批次写入 API | `Row`（`ledger_parquet_io::Row`）、`ParquetIoError`、`BatchSummary`、`BatchSink` | public API / contract+command+query | workspace、connector/connection/dataset adapters；payload owner=connection/dataset |
| component / workspace | 跨资源工作区锁 | `ResourceLocks` | public API / contract | workbench commands、DAG/dataset 执行串行化 |
| component / store | SQLite/Parquet 存储公开 API | `ParquetStore`、`Result`（`ledger_db::Result<T>` 公开错误别名） | public API / contract | parquet catalog、各持久化 adapter |
| component / tauri-host | 宿主组合根与 adapter | `PendingApproval`、`PendingApprovals`、`TauriEvents`、`TauriApproval`、`ToolServices`、`RuntimePaths`、`EngineRunner`、`TransformContainerRunner`、`AppError`、`CommandResult` | public API / contract | src-tauri runtime；不把宿主机制泄漏为业务 namespace |

## 2. IPC 完整映射（75/75）

所有项 `surface=IPC`。`api.*` 是手写适配器消费者；`bindings.ts` 是生成消费者，改名时必须同步 handler、bindings、api 与实际 UI 调用。目标名遵循 namespace 前缀与 `task_run` 最长前缀；新增的 `get/list` 只用于当前缺少谓词的查询名。`data_*` 11 项按 ADR-036 补记拆分为 `connection_*` / `dataset_*`（NRM-12）：IPC 跟随来源判据，同一操作允许跨面同名——§0.1 已规定同名不同 surface 是不同注册项。

### 2.1 app / project / transform / snapshot（19）

| 当前名 | kind | 参数 → 返回 | axis / namespace / owner | secondary_effects | consumers |
|---|---|---|---|---|---|
| `app_get_snapshot` | query | `()` → `AppSnapshot` | system / app / AppConfig 组合投影 | — | `api.snapshot` |
| `app_select_engine` | command | `kind` → `AppSnapshot` | system / app / AppConfig.engine | 清 self-check；探测 agent-runtime | `api.selectEngine` |
| `app_prepare_environment` | command | `()` → `AppSnapshot` | system / app / 环境准备投影 | 写 self-check、image/cache | `api.prepareEnvironment` |
| `app_open_project` | command | `projectDir` → `AppSnapshot` | system / app / 当前项目与最近项目 | 清 stale staging；读 self-check | `api.openProject` |
| `project_create` | command | `projectName, example` → `AppSnapshot` | resource / project / Project | 在 AppConfig.projectsRoot 下创建项目；写当前/最近项目与 `.ledger/policy.json` | `api.createProject` |
| `app_set_projects_root` | command | `path` → `AppSnapshot` | system / app / AppConfig.projectsRoot | 写项目根目录设置 | `api.setProjectsRoot` |
| `app_clear_project` | command | `()` → `AppSnapshot` | system / app / 当前项目选择 | — | `api.clearProject` |
| `app_remove_project` | command | `path` → `AppSnapshot` | system / app / 最近项目列表 | 将项目目录移入同级 `.ledger-archive`；可同时清当前项目选择 | `api.removeProject` |
| `project_import_file` | command | `source` → `String` | resource / project / ProjectFile | 写 `original/` | `api.importProjectFile` |
| `project_list_files` | query | `()` → `ProjectFile[]` | resource / project / ProjectFile 投影 | — | `api.listProjectFiles` |
| `project_read_artifact` | query | `path` → `ArtifactPreview` | resource / project / 项目内 artifact 预览 | — | `api.readArtifact` |
| `task_run_get_trace_graph` | query | `taskRunId` → `TraceGraph` | resource / task_run / 单次运行声明式血缘投影 | — | `api.taskRunTraceGraph` |
| `transform_script_list` | query | `()` → `TransformScript[]` | resource / transform / TransformScript 定义投影 | — | `api.listTransformScripts` |
| `transform_script_read` | query | `scriptId` → `String` | resource / transform / TransformScript 完整不可变源码 | — | `api.readTransformScript` |
| `transform_list` | query | `()` → `TransformRecord[]` | resource / transform / TransformRecord | — | `api.listTransforms` |
| `transform_preview` | query | `transformId,status,limit` → `ArtifactPreview` | resource / transform / TransformRecord 结果预览 | — | `api.previewTransform` |
| `transform_review_rows` | command | `transformId,rowIds,action,note` → `TransformRecord` | resource / transform / ReviewEntry + 结果行状态 | 原地重写 `result.parquet` 的 `_review_status` 与 `review_counts` | `api.reviewTransformRows` |
| `transform_list_review_entries` | query | `transformId` → `ReviewEntry[]` | resource / transform / ReviewEntry | — | `api.listReviewEntries` |
| `snapshot_restore` | command | `runId` → `AppSnapshot` | resource / snapshot / SnapshotInfo | 写 Project 工作区；读 RunRecord | `api.restoreSnapshot` |
| `snapshot_get_usage` | query | `()` → `SnapshotUsage` | resource / snapshot / SnapshotUsage | — | `api.snapshotUsage` |
| `app_set_language` | command | `preference` → `AppSnapshot` | system / app / LanguagePreference/Locale | 写应用配置与运行时 locale | `api.setLanguage` |

### 2.2 conversation / model / connection / policy（24）

| 当前名 | kind | 参数 → 返回 | axis / namespace / owner | secondary_effects | consumers |
|---|---|---|---|---|---|
| `conversation_create` | command | `()` → `ConversationSession` | resource / conversation / ConversationSession | 写 session.json | `api.createSession` |
| `conversation_load` | query | `sessionId` → `ConversationSession` | resource / conversation / ConversationSession | — | `api.loadSession` |
| `conversation_list_context_records` | query | `sessionId` → `ContextRecord[]` | resource / conversation / ContextRecord | — | `api.contextRecords` |
| `policy_list_prompt_capabilities` | query | `source` → `PromptCapabilities` | resource / policy / PromptCapabilities | — | `api.promptCapabilities` |
| `policy_save_prompt_capability` | command | `input` → `PromptCapabilities` | resource / policy / PromptCapability | `previousSlug` 改名先写新定义再删旧定义；kind=skill 删除旧技能目录；与 Skill 共享文件 | `api.savePromptCapability` |
| `policy_delete_prompt_capability` | command | `kind,source,slug` → `PromptCapabilities` | resource / policy / PromptCapability | kind=skill 时删除整个技能目录；与 Skill 共享文件 | `api.deletePromptCapability` |
| `conversation_send_message` | command | `sessionId,text,skillIds` → `ConversationSession` | resource / conversation / Message/Turn | model/tool calls、Approval、Run/Data/Task 等按工具登记 | `api.sendMessage` |
| `conversation_resolve_approval` | command | `sessionId,callId,action` → `null` | resource / conversation / ApprovalDecision | 继续工具调用；可写 PolicyGrant/ConnectionGrant | `api.resolveApproval` |
| `conversation_list_pending_approvals` | query | `sessionId` → `ApprovalRequest[]` | resource / conversation / ApprovalRequest | — | `api.pendingApprovals` |
| `model_infer` | command | `sessionId,endpointId,inputPath,instruction` → `ConversationSession` | resource / model / ModelEndpoint 推理 | 写 Conversation/Context/ToolCall/session artifact | `api.runModelInfer` |
| `model_get_settings` | query | `()` → `ModelSettings` | resource / model / ModelSettings | — | `api.modelSettings` |
| `model_list_endpoint_views` | query | `()` → `ModelEndpointView[]` | resource / model / ModelEndpointView | — | `api.modelEndpointViews` |
| `model_save_settings` | command | `settings` → `ModelSettings` | resource / model / ModelSettings | 分配 credentialRef；不直接写 secret | `api.saveModelSettings` |
| `model_save_credential` | command | `endpointId,apiKey` → `null` | resource / model / ModelCredentialRef | 写/删 Keychain | `api.saveModelCredential` |
| `model_list_key_hints` | query | `()` → `Map<String,String>` | resource / model / credential hint 投影 | 读 Keychain，不返回原文 | `api.modelKeyHints` |
| `model_test` | command | `endpointId` → `TestOutcome` | resource / model / ModelEndpoint 探测 | 外部 HTTP 调用 | `api.testModel` |
| `connection_list` | query | `()` → `Connection[]` | resource / connection / Connection | — | `api.connections` |
| `connection_save` | command | `connection,credential` → `Connection[]` | resource / connection / Connection | 写 Keychain；校验 connector endpoint | `api.saveConnection` |
| `connection_delete` | command | `id` → `Connection[]` | resource / connection / Connection | 删 Keychain；保留 Backup 软引用 | `api.deleteConnection` |
| `connection_test` | command | `id` → `TestOutcome` | resource / connection / Connection 探测 | SQL 连接执行 `SELECT 1`；S3/HTTP/Snowflake/MCP 调 `connector.discover` | `api.testConnection` |
| `policy_get` | query | `()` → `ProjectPolicy` | resource / policy / ProjectPolicy | — | `api.projectPolicy` |
| `policy_save_context` | command | `context` → `ProjectPolicy` | resource / policy / ContextPolicy | 保留既有 grants | `api.saveContextPolicy` |
| `policy_revoke_grant` | command | `tool,target,category` → `ProjectPolicy` | resource / policy / PolicyGrant | — | `api.revokeGrant` |
| `policy_revoke_connection_grant` | command | `connectionId,resource,action` → `ProjectPolicy` | resource / policy / ConnectionGrant | 使 Connection fingerprint 授权失效 | `api.revokeConnectionGrant` |

### 2.3 connection / dataset / task_run / backup / task / oauth（32）

左列为当前名（`data_*` 11 项仍为现名）；目标列按 ADR-036 补记拆分到 `connection_*` / `dataset_*`。

| 当前名 | kind | 参数 → 返回 | axis / namespace / owner | secondary_effects | consumers |
|---|---|---|---|---|---|
| `connection_get_catalog` | query | `connectionId` → `Catalog?` | resource / connection / Catalog | — | `api.dataCatalog` |
| `connection_discover` | command | `connectionId` → `Catalog` | resource / connection / Catalog | 外部元数据读取；写 catalog.json | `api.dataDiscover` |
| `connection_extract` | command | `connectionId,resource` → `ExtractionBatchSummary` | resource / connection / ExtractionRecord | Watermark/Parquet 写入、Connection 读取；引用判断靠记录/冻结 DAG 扫描（不建 `reference` 表） | `api.dataExtract` |
| `connection_list_batches` | query | `connectionId,resource` → `ExtractionBatchSummary[]` | resource / connection / Extraction 投影 | — | `api.dataBatches` |
| `task_run_manual_transform` | command | `sql,inputs` → `TransformAttempt` | resource / task_run / 手动 SQL 工作台 | 登记不可变 TransformScript，创建并冻结单节点 DAG，经独立 TaskRun 写带完整归属的 TransformRecord 与 Parquet | `api.taskRunManualTransform`；ADR-049 |
| `dataset_diff` | command | `left,right,keyColumns` → `DiffAttempt` | resource / dataset / DiffRecord | 写 diff_run、Parquet；引用判断靠记录/冻结 DAG 扫描（不建 `reference` 表） | `api.dataDiff` |
| `dataset_list_diffs` | query | `()` → `DiffRecord[]` | resource / dataset / DiffRecord | — | `api.dataDiffs` |
| `dataset_preview` | query | `table` → `ArtifactPreview` | resource / dataset / Dataset 预览 | — | `api.dataPreview` |
| `dataset_preview_diff` | query | `diffId` → `ArtifactPreview` | resource / dataset / Diff 预览 | — | `api.dataPreviewDiff` |
| `connection_delete_batch` | command | `connectionId,resource,extractionId` → `ExtractionBatchSummary[]` | resource / connection / ExtractionRecord | 仅无共享引用（diff / 变换输入 / 冻结任务 DAG）时删物理 blob；不删 extraction DB 行；返回保留记录投影 | `api.dataDeleteBatch` |
| `dataset_delete_diff` | command | `diffId` → `DiffRecord[]` | resource / dataset / DiffRecord | 删结果 blob；保留 diff_run；返回保留记录投影 | `api.dataDeleteDiff` |
| `task_run_list_pending` | query | `()` → `TaskRunDto[]` | resource / task_run / awaiting_confirmation 投影 | — | `api.taskRunListPending` |
| `task_get_graph` | query | `taskId` → `DagGraphDto?` | resource / task / TaskGraph | 读取存储 DAG（含待再确认与归档）；新运行另走 runnable 校验 | `api.taskGraph` |
| `task_run_start` | command | `taskId,mode` → `TaskRunDto` | resource / task_run / TaskRun 状态机 | Extraction/Parquet/Backup/Connection 写入 | `api.taskRunStart` |
| `task_run_next` | command | `taskRunId` → `TaskRunDto` | resource / task_run / DagState | 同 DAG 节点副作用 | `api.taskRunNext` |
| `task_run_abort` | command | `taskRunId` → `TaskRunDto` | resource / task_run / TaskRun 状态机 | 取消 deliverables | `api.taskRunAbort` |
| `task_run_preview` | command | `taskId` → `TaskRunDto` | resource / task_run / dry-run + RowImpact | Extraction/Backup/Parquet；不写目标表 | `api.taskRunPreview` |
| `task_run_approve` | command | `taskRunId,nodeId,plan,approvedRowImpact` → `TaskRunDto` | resource / task_run / Deliverable 审批 | 冻结 DeliverPlan/RowImpact | `api.taskRunApprove` |
| `task_run_cancel` | command | `taskRunId` → `TaskRunDto` | resource / task_run / TaskRun 状态机 | 取消 deliverables | `api.taskRunCancel` |
| `task_run_list_by_task` | query | `taskId` → `TaskRunDto[]` | resource / task_run / TaskRun 历史投影 | — | `api.listTaskRunsByTask` |
| `task_create_restore` | command | `backupId,connectionId` → `RestoreTaskDto` | resource / task / Task + TaskGraph | 读 Backup；任务直接 finalize 为 deliverable | `api.restoreCreateTask` |
| `backup_list` | query | `()` → `BackupRowDto[]` | resource / backup / BackupRecord | — | `api.backupList` |
| `task_create` | command | `name,sessionId,template` → `TaskDto` | resource / task / Task | 记录 Conversation 来源；不是模型工具 | `api.createTask` |
| `task_list` | query | `()` → `TaskDto[]` | resource / task / Task | — | `api.listTasks` |
| `task_update_description` | command | `taskId,description,expectedDescriptionRevision` → `TaskDto` | resource / task / Task Markdown 描述与乐观锁版本 | 真实文本变化使 DAG 确认失效并回到 exploring；归档只读 | `api.updateTaskDescription`、Task 描述视图 |
| `task_confirm_dag` | command | `taskId,expectedDescriptionRevision` → `TaskDto` | resource / task / Task 存储 DAG 再确认 | 仅推进 `dag_description_revision` 并恢复 deliverable；不改图 | `api.confirmTaskDag`、Task DAG 视图 |
| `task_update_status` | command | `taskId,target` → `TaskDto` | resource / task / Task 状态机 | 不允许直接进入 deliverable；就绪仅由定稿或再确认建立 | `api.updateTaskStatus` |
| `task_delete` | command | `taskId` → `null` | resource / task / Task | DB 约束处理关联记录 | `api.deleteTask` |
| `oauth_start_login` | command | `()` → `StartLoginResult` | resource / oauth / PendingAuth | 写内存 PKCE/state；前端打开系统浏览器 | `api.oauthStartLogin` |
| `oauth_handle_callback` | command | `deepLinkUrl` → `AuthSnapshot` | resource / oauth / AuthSession/TokenSet | provider exchange；写 Keychain 与 Session；不再发完成标记（NRM-09 已关闭） | `api.oauthHandleCallback` |
| `oauth_get_status` | query | `()` → `AuthSnapshot` | resource / oauth / AuthSnapshot | 读 Keychain；可触发状态镜像同步 | `api.oauthStatus` |
| `oauth_logout` | command | `()` → `null` | resource / oauth / TokenSet/AuthSession | provider revoke；清 Keychain/Session | `api.oauthLogout` |

计数复核：18 + 24 + 32 = 74。`task_create` 是 IPC command，不是 Registry 中的 `task.create` 模型工具；两者不得因词形相近而虚构跨面等价关系。

## 3. 模型工具完整映射（16/16）

所有项 `surface=model-tool`。wire 规则为 canonical 的 `.` → `_`；chat-exposed 工具才进入模型 schema。策略消费者包括 `PreparedCall.tool`、永久 grant、审批卡、`ToolCallRecord`、prompt/schema、测试与 transcript。

| canonical → wire | chat | 输入 | kind / axis / namespace / owner | secondary_effects | 目标映射与消费者 |
|---|---|---|---|---|---|
| `project.read` → `project_read` | 是 | `path` | query / resource / project / ProjectFile | ToolCallRecord | 不变；system prompt、policy、audit |
| `project.write` → `project_write` | 是 | `path,content,overwrite` | command / resource / project / ProjectFile | 工作区写入、ToolCallRecord | 不变；system prompt、policy、audit |
| `skill.create` → `skill_create` | 是 | `source,slug,name,description,content` | command / resource / skill / Skill | 写 PromptCapabilities 投影、ToolCallRecord | 不变；system prompt、composer、settings |
| `task.update_description` → `task_update_description` | 是 | `description,expectedDescriptionRevision` | command / resource / task / Task Markdown 描述 | CAS 更新完整描述与版本、真实变更使 DAG 确认失效、ToolCallRecord（Automatic）；任务身份仅由会话绑定解析，无逐次审批卡 | ADR-043；当前会话唯一 Task；冲突返回最新描述与版本 |
| `task.update_dag` → `task_update_dag` | 是 | `nodes,edges,expectedDescriptionRevision,expectedDagHash` | command / resource / task / TaskGraph | 完整替换候选 DAG；校验 TransformScript 引用、Connection 与 DatasetRef；不写执行记录、无逐次审批卡 | ADR-043、ADR-049；候选确认与 TaskRun 创建分离 |
| `task.finalize` → `task_finalize` | 是 | `expectedDescriptionRevision,expectedDagHash` | command / resource / task / Task+TaskGraph | 状态 exploring→deliverable；冻结当前候选 DAG 与描述确认版本；ToolCallRecord；仍需审批 | ADR-043、ADR-049；不接收替换图 |
| `connection.preview` → `connection_preview` | 是 | `connectionId,sql,params,maxRows` | command / resource / connection / 外部 Connection SQL 探针 | Connection 读取、CSV 会话产物、ToolCallRecord；不建 TransformRecord、无下游、parquet 即写即删 | ADR-036：`connection.query`→`connection.preview`；预览探针，不物化 |
| `connection.discover` → `connection_discover` | 是 | `connectionId` | command / resource / connection / Catalog | Connection 读取、catalog.json、ToolCallRecord | B4 由 `data.discover` 改名；catalog 是 Connection 的发现产物，不是 data 聚合 |
| `connection.call` → `connection_call` | 是 | `connectionId,name,arguments` | command / resource / connection / MCP action | 外部动作、session artifact、ToolCallRecord；`permanent_allowed=false`，不写新永久 Connection grant | B4 由 `data.call` 改名；MCP 是 ConnectionKind，不是独立域 |
| `connection.extract` → `connection_extract` | 是 | `connectionId,resource,watermark,retryOf` | command / resource / connection / ExtractionRecord | Watermark/Parquet、ToolCallRecord；引用判断靠记录/冻结 DAG 扫描（不建 `reference` 表） | ADR-036：`data.extract`→`connection.extract`；读外部 connection，按来源归 connection 域 |
| `script.write` → `script_write` | 是 | `name,language,source` | command / resource / transform / TransformScript | 写不可变 Script 内容与 TransformScript 定义、ToolCallRecord（Automatic）；不执行、无审批卡 | ADR-048：返回 `scriptId` 与 `scriptHash`，会话卡片可预览完整源码 |
| `dataset.schema` → `dataset_schema` | 是 | `table` | query / resource / dataset / ColumnInfo | 只读 DatasetRef 的列名和逻辑类型；无数据行、无持久文件、无 TransformRecord，Automatic；任务会话也可用 | 结构检查专用；禁止以 `dataset.diff` 或 `project.read` 代替 |
| `dataset.diff` → `dataset_diff` | 是 | `left,right,keyColumns,retryOf` | command / resource / dataset / DiffRecord | diff_run、Parquet、ToolCallRecord；引用判断靠记录/冻结 DAG 扫描（不建 `reference` 表） | ADR-036：`data.diff`→`dataset.diff`（域 data→dataset） |
| `http.fetch` → `http_fetch` | 是 | `method,url,headers,bodyPath,maxBytes`（Rust 另收 `outputName`） | command / capability / http / 通用 HTTP 通道 | 外部 HTTP、Conversation session artifact、ToolCallRecord | B4 由 `data.fetch` 改名；唯一接入族例外（无聚合无记录） |
| `compute.run` → `compute_run` | 是 | `command,network` | command / capability / compute / 通用工作区执行通道 | RunRecord、Snapshot、Project artifacts、checks、ToolCallRecord | B4 由 `container.run` 改名；注册表 L203 钉住 |
| `model.infer` → `model_infer` | **否** | `endpointId,inputPath,instruction,outputSchema,maxBytes` | command / resource / model / ModelEndpoint | 外部推理、Conversation/Context/ToolCall/session artifact | 不变；只经 IPC `model_infer` 显式入口 |

工具纯改名还必须同步前端展示查表：`src/i18n/en.ts:796-805`、`src/i18n/zh.ts:772-781` 以 canonical 名为字典键，`src/lib/labels.ts:99-101` 的 `toolLabel` 直接用 `dict.tools[tool]` 查询；它们不是可忽略的文案。

当前 16 个 canonical（15 chat-exposed + 隐藏的 `model.infer`）与 16 个 wire 逐项唯一；`mod.rs` 的 `wire_names_cover_every_registered_tool` 门禁（NRM-07 已关闭）断言 canonical/wire 集合无碰撞且与文档列表一致。工具面 wire 全集：`project_read / project_write / connection_preview / connection_discover / connection_call / connection_extract / script_write / dataset_schema / dataset_diff / http_fetch / compute_run / skill_create / task_update_description / task_update_dag / task_finalize / model_infer`。ADR-049 删除 `dataset.transform` / `dataset_transform` 模型工具；手动工作台仅保留 §2 的 `task_run_manual_transform` IPC，并经同一 DAG TaskRun 执行。

## 4. 事件与 deep link

| 当前名 | surface / kind | axis / namespace / owner | payload | secondary_effects | consumers |
|---|---|---|---|---|---|
| `conversation://event` | event / event | resource / conversation / AgentEvent envelope | `AgentEvent{kind,sessionId,...}` | 前端 transcript/approval/tool views | `src-tauri/src/agent.rs:15-32` → `use-conversation.ts:20,113-127` |
| `oauth://deep-link` | event / event | resource / oauth / PendingAuth+AuthSession | 单个生产者：`lib.rs` 把 OS 交来的 deep-link URL 原样发出；callback 不再发完成标记（NRM-09 已关闭，`c788ac5`） | URL 触发 `oauth_handle_callback`；前端只转发 `ledger://oauth/callback` 形状的 payload | `src-tauri/src/lib.rs:190-200` → `login-page.tsx:107-127` |
| `oauth://auth-expired` | event / event | resource / oauth / AuthSession | reason string | 前端退出登录态 | `oauth.rs:38` → `App.tsx:52-71` |
| `ledger://oauth/callback` | OS deep link / command | `scheme=ledger` + resource / oauth / callback | `code,state` query | 换 token、写 Keychain | `tauri.conf.json:36-41`、`oauth.rs:26-38,123-129` |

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
| `diff` | command | tabular-engine | `WorkerDiffRequest/Response` / data.Diff | `ledger-tabular-client`、dataset.diff |
| `preview` | query | tabular-engine | `WorkerPreviewRequest` → bounded rows / app.ArtifactPreview | dataset/transform preview |
| `query` | command | tabular-engine | `WorkerQueryRequest/Response` / transform.TransformRecord | 本地 IPC 即时 SQL（AdHoc 变换） |

公共错误为 `WorkerError{code,message}`，envelope 为 `WorkerEnvelope::{Succeeded,Failed}`。该进程没有自定义 CLI 子命令；stdin/stdout 协议就是公开入口。

### 5.3 container / transform

- `compute.run` 目标工具通过 `CommandRunner` 调用 Docker/Podman CLI；`docker` / `podman` 是 external 标准词，容器名 `ledger-run-<runId>`、镜像 `ledger-base:dev`、标签 `dev.ledger.revision` 归 component/agent-runtime。
- DAG transform 的宿主→runner 入口是 `/work/manifest.json` 与 `query.sql`/`script.py`；`executor.rs` 写源码和 manifest，`TransformContainerRunner` 以空 env 启动镜像内 `/usr/local/bin/ledger-transform-runner.py`。仅 Python 分支由 `transform_runner.py` 设置 `LEDGER_INPUT_PATH`、`LEDGER_INPUT_PATHS`、`LEDGER_OUTPUT_PATH`，供 agent 生成的 Python 脚本读取；SQL 走 manifest，不使用这三个变量。owner=component/transform-runner，运行时由 agent-runtime 执行，payload owner=dataset。
- `MinimalRunRequest/Outcome` 是 component API，不另造 RunRecord；完整 `compute.run` 才写 run/snapshot/check 记录。

## 6. 持久化与工作区文件注册表

§6.1／§6.2 以及 §1／§2 中的存储位置与 secondary effects 描述当前实现；ADR-044 已接受但尚未实施的目标契约集中登记在 §6.3。目标项不提前计入 §0.2 的当前代码与 schema 数量，实施完成后再替换当前项。

### 6.1 SQLite（`~/.ledger/projects/<project-dir-name>/ledger.db`，`LEDGER_HOME` 可覆盖根）

| table | owner | 公开字段契约（全部列） | secondary_effects / consumers |
|---|---|---|---|
| `connection` | connection | `connection_id,label,kind,config,created_at,updated_at` | extraction FK、连接配置镜像 |
| `extraction_watermark` | data | `connection_id,resource,watermark,updated_at,last_extraction_id` | connection FK、extract |
| `extraction` | data | `extraction_id,connection_id,resource,write_mode,status,primary_key,schema,row_count,bytes,file_hash,rows_hash,watermark_before,watermark_after,initiated_by,retry_of,task_run_id,started_at,finished_at,files` | connection/parquet/task_run 引用 |
| `parquet` | data（统一物理 blob 索引） | `sha256,size_bytes,row_count,created_at,ref_count` | transform/backup/task_run/diff/extraction 共用；组件实现为 parquet-catalog |
| `reference` | data（预留跨资源引用索引） | `id,source_type,source_id,target_type,target_id` | schema 已创建但当前无读写 consumer；删除/保留检查实际遍历业务记录，不能登记为现行完整性机制；见 NRM-10 |
| `diff_run` | data | `diff_id,left,right,key_columns,schema_delta,counts,result_ref,result_hash,output_hash,status,error_code,initiated_by,retry_of,started_at,finished_at` | parquet、dataset.diff；引用判断靠记录/冻结 DAG 扫描（不建 `reference` 表） |
| `transform_run` | transform | `transform_id,task_id,parent_run_id,node_id,name,implementation,script_hash,inputs,requires_review,reviewable_columns,status,error_code,initiated_by,retry_of,schema,row_count,bytes,result_hash,semantic_hash,evidence_hash,started_at,finished_at` | parquet、DAG executor、复核；任务/运行/节点归属均必填 |
| `task` | task | `task_id,name,command,network,origin_run_id,provenance,dag,status,created_at` | run/conversation 血缘声明引用（`provenance`） |
| `task_run` | task_run | `task_run_id,task_id,phase,status,inputs,initiated_by,retry_of,started_at,finished_at,error_code,plan,approved_row_impact,rerun_row_impact,second_gate_passed,written_rows,reconciliation,dag_state,source_ref` | deliverable 时关联 Backup/Parquet/Connection；变换产物归 `transform_run`，本表只留运行审计与交付列 |
| `task_run_deliverable` | task_run | `task_run_id,node_id,status,plan,rows_path,approved_row_impact,rerun_row_impact,second_gate_passed,written_rows,reconciliation,error_code,started_at,finished_at` | task_run FK、sink approval/execution |
| `backup` | backup | `backup_id,file_hash,rows_hash,task_run_id,target_table,connection_id,started_at,finished_at` | parquet/task_run FK；connection 软引用 |

 schema 当前 `SCHEMA_VERSION=13`；未上线阶段版本不匹配会删库重建，不为 wire/表名改名增加兼容层。

### 6.2 文件、目录与保留列

| 当前名字 | surface / kind | owner | consumers / secondary_effects |
|---|---|---|---|
| `original/<file>` | workspace path / record | project | `project_import_file`、project.read、context scan |
| `ledger.checks.json` | workspace file / contract | run | run prepare；复制为 run 目录 `checks.json` |
| `.ledger/policy.json` | workspace file / record | policy | policy IPC、approval grants；`POLICY_VERSION` 当前 4，工具改名后目标 5 |
| `.ledger/connections.json` | workspace file / record | connection | connection IPC、credentialRef |
| 应用配置目录 `config.json` | application file / record | app.AppConfig | 当前/最近项目、engine、language；由 `src-tauri/src/storage.rs` 读写 |
| 应用配置目录 `self-check.json` | application file / record | app 组合持久化；payload=agent-runtime.SelfCheckReport | prepare/select engine、首屏自检读取；可清除重建 |
| 应用配置目录 `model.json` | application file / record | model | model IPC、infer/test；不是现行项目 `.ledger/model.json` |
| `.ledger/connections/<id>/catalog.json` | workspace file / record | data.Catalog | connection.discover/catalog/extract；Connection 为输入 |
| `.ledger/sessions/<id>/session.json` | workspace file / record | conversation | create/load/send session |
| `.ledger/sessions/<id>/tool-calls.jsonl` | workspace file / record | conversation.ToolCallRecord | 全工具审计、trace graph |
| `.ledger/sessions/<id>/context.jsonl` | workspace file / record | conversation.ContextRecord | model context audit、context IPC |
| `.ledger/sessions/<id>/artifacts/<callId>/...` | workspace path / record | conversation envelope；具体 payload 归对应资源 | query/fetch/mcp/infer 等工具产物 |
| `.ledger/runs/<runId>/{run.json,stdout.log,stderr.log,checks.json}` | workspace path / record | run | compute 执行、trace、snapshot restore；依赖流程可选写 `deps-lock.log`、`deps-install.log` |
| `.ledger/snapshots/<runId>/` | workspace path / record | snapshot | run create/prune、snapshot restore；写 Project |
| `.ledger/transforms/<id>/{result.parquet,evidence.parquet}` | workspace path / record | transform | transform register/preview/review；记录本体在 `transform_run`；复核状态写在 result 的 `_review_status` |
| `_review_status`、`_row_id` | Parquet reserved columns / contract | transform（Declared 复核门） | review 行状态与稳定行引用 |
| `_change_type` | Parquet reserved column / contract | data.Diff | diff result；`ChangeKind` 词源 |
| `.ledger/parquet/<hash>.parquet` | workspace path / record | data（物理 blob） | extraction/diff/transform/backup 共同引用 |
| `.ledger/tmp/{extractions,diffs,queries}/<id>/...` | workspace path / record | data 各对应聚合 | staging commit 后进入 `.ledger/parquet` |
| `<project>/tmp/dag/<taskRunId>/<nodeId>/{query.sql\|script.py,manifest.json,status.json,stdout.log,stderr.log,output.parquet}` | workspace path / contract | transform-runner；payload=data | SQL/Python 二选一源码文件；executor 写源码+manifest，容器写 status/output，Tauri runner 写 stdout/stderr；实际根不是 `.ledger/tmp` |
| `.ledger/deliver-pending/<id>.json` | legacy/defensive workspace path | task_run | 仅有路径构造与存在性检查，无当前 producer；现行审批状态在 `task_run_deliverable`，见 NRM-10 |
| `.ledger/commands/<slug>.md` | workspace file / record | policy.PromptCapability | settings/composer |
| `.ledger/skills/<slug>/SKILL.md` | workspace file / record | skill；policy 投影为 secondary | skill.create、settings/composer |
| 全局配置 `commands/`、`skills/` | workspace file / record | policy / skill 同上 | global PromptCapability |

`.ledger/extractions` 与 `.ledger/diffs/<id>/result.parquet` 不再是当前统一存储的事实路径；仍残留在工具 schema/prepare/system prompt 中，按 NRM-03 处理，不能登记成第二套现行路径。

### 6.3 ADR-044 目标持久化命名映射（已接受，待实施）

项目唯一状态根为 **`<project>/.ledger/ledger.db`**。`~/.ledger/projects/<path-hash>/`、`project-path` sidecar、`LEDGER_HOME` 和绝对路径哈希寻址全部删除；`ledger_db::open(project_dir)` 直接打开项目内数据库。应用级 `config.json`、`model.json`、`self-check.json` 与全局 commands／skills 仍在操作系统应用配置目录；尤其 **`model.json` 名称与位置保持不变**。

**表与字段目标：**

| owner | 目标表／字段契约 | 取代的当前持久化与约束 |
|---|---|---|
| conversation | `conversation_session`、`conversation_message`、`message_tool_call`；消息 `(session_id, ordinal)` 唯一 | `session.json`；消息稳定 ID、短事务增量写入，不再整份覆盖会话 |
| conversation / audit | `tool_call`、`context_record` 及上下文明细 | `tool-calls.jsonl`、`context.jsonl`；TraceGraph 改为 SQL 投影，消息／审计／永久授权同事务 |
| run | `run`、`run_artifact`、`run_verification`，以及规则快照、规则结果、依赖和 Snapshot 元数据；`run_artifact(run_id, path)` 唯一 | `run.json`、运行目录 `checks.json`；`run` 与 `task_run` 始终是独立聚合，不合并表或状态机 |
| transform / review | **`review_entry`**：`(transform_id, sequence)` 唯一并追加，保存 `result_hash`，复合外键绑定 Transform 结果版本 | `.ledger/transforms/<id>/reviews.jsonl`；ADR-040 两阶段状态机不变，`review_counts` 改为查询投影，复核不改写 Parquet 或 Transform 哈希 |
| project / imported | **`imported_file`**：ID、原始文件名、内容哈希、大小、格式、导入时间；`DatasetRef::ImportedFile` 使用 ID + hash | 根目录 `original/<file>`（及更早 `imports/<file>`）与 `DatasetRef::ProjectFile` 的导入语义；`ProjectFile` 不再一物两义 |
| project / generated | **`generated_file`** 当前表：`logical_path` 唯一，`current_hash`、大小、来源；**`generated_file_version`**：`(logical_path, hash)` 唯一，来源会话／Run、创建时间、保留关系 | 可覆盖的项目文件路径；当前指针在 SQLite，Run／Snapshot／Diff 等引用明确 `(logical_path, hash)` 版本 |
| task / script | **`script`**：内容哈希、语言、来源、创建时间；**`transform_script`**：命名定义；DAG 保存 `TransformSpec.Script.scriptId` | 内联 SQL、物理路径引用和仅保存 `scriptHash` 的 Python 变体；执行时解析并校验不可变源码 |
| connection / catalog | `connection` 为唯一连接注册表；**`connection_catalog`**、**`connection_resource`** 保存快照和资源结构，`(connection_id, resource)` 唯一 | `connections.json`、`connections/<id>/catalog.json` 及双写／回退；内存快照只能作数据库缓存 |
| policy | **`project_policy`**、**`policy_grant`**、**`connection_grant`**；项目／连接授权以完整授权键唯一 | `.ledger/policy.json`；加载、授权、撤销和运行时 `authorize` 共用 SQLite，凭证仍只放 Keychain |
| transform | `transform_run` 删除 **`result_ref`**；**`evidence_ref` → `evidence_hash`**；保留 `result_hash`，两个内容哈希均引用 `parquet(sha256)`；`result_hash`／`evidence_hash`／`semantic_hash` 登记后不可变 | 物理结果／证据路径、私有 Transform blob 目录、可漂移的 `review_counts` 权威列 |
| dataset / diff | `diff_run` 删除 **`result_ref`**，保留 `result_hash` 引用 `parquet(sha256)` | Diff 冗余物理结果路径；Preview、血缘和保留检查按记录 + 哈希解析 |
| dataset / parquet | `parquet(sha256)` 只接受完整小写 SHA-256；统一索引 Extraction／Transform／Diff／Query／Backup 内容 | 截断哈希文件名、类型私有目录和 `touch_index`；引用消失后才回收 blob |

审计、上下文、Review 和运行规则快照禁止更新／删除；状态与结果字段组合由 CHECK、外键和 Rust 类型闭合。未上线阶段提升 `SCHEMA_VERSION` 并重建，不增加 legacy fallback、迁移脚本或 JSON／SQLite 双读双写。

**逻辑路径与物理路径目标：**

| 逻辑契约 | 目标物理路径 | 边界 |
|---|---|---|
| `DatasetRef::ImportedFile`（ID + hash） | `<project>/.ledger/imports/<hash>/<filename>` | `original` 改名为 **`imports`**；不可变、同名不覆盖、同内容可复用，由 ImportedFile resolver 校验哈希 |
| `script_hash` | `<project>/.ledger/scripts/<hash>.sql`、`<project>/.ledger/scripts/<hash>.py` | 不可变 SQL / Python 脚本内容；修改产生新哈希，TransformScript 以 `scriptId` 绑定名称、语言和哈希，不向业务层暴露私有寻址规则 |
| Generated `logical_path` + `current_hash` | `<project>/.ledger/generated/objects/<hash>/<filename>` | Agent 只使用逻辑相对路径；当前指针可变，内容版本不可变 |
| Generated staging `<runId>` | `<project>/.ledger/generated/tmp/<runId>/` | Run 唯一可写挂载；校验、原子提交、事务更新当前指针后清理 |
| Parquet 记录／`DatasetRef` + 完整 hash | `<project>/.ledger/parquet/<hash>.parquet` | 五类最终产物共用；catalog 独占 ID／ref → 记录 → hash → path → 内容校验 |
| Parquet staging | `<project>/.ledger/parquet/tmp/` | extraction／diff／query／transform／reviewed／connection Preview 共用，不再按类型分目录 |
| Conversation session + 非 Parquet artifact 逻辑名 | `<project>/.ledger/sessions/<sessionId>/` | 仅保存 connection.preview、http.fetch、connection.call 等工具的非 Parquet 内容；DAG 转换不写 CSV；会话、消息和审计元数据全在 SQLite |
| Run `OutputStream`／日志种类 | `<project>/.ledger/runs/<runId>/{stdout.log,stderr.log}`，依赖流程可保留对应日志 | 只存流式日志；Run 记录有界读取，不保存整份大日志 |
| Snapshot `runId`、根文件路径与 Generated `(logical_path, hash)` | `<project>/.ledger/snapshots/<runId>/` | 文件系统只存根目录用户文件；元数据和 Generated 版本清单在 SQLite |
| PromptCapability／Skill slug | `<project>/.ledger/commands/`、`<project>/.ledger/skills/`；全局配置目录同名协议 | Markdown 文件协议保持不变 |
| 用户项目声明 | `<project>/ledger.checks.json` 及用户直接维护的根目录文件 | 不纳入应用私有状态根；运行规则副本进入 SQLite |

以下旧物理路径或字段不再属于目标契约：`.ledger/sessions/<id>/{session.json,tool-calls.jsonl,context.jsonl}`、`.ledger/runs/<id>/{run.json,checks.json}`、`.ledger/transforms/`、`.ledger/connections.json`、`.ledger/connections/<id>/catalog.json`、`.ledger/policy.json`、`.ledger/tmp/{extractions,diffs,queries}/`、`<project>/tmp/dag/` 和 `~/.ledger/projects/`。旧 JSON／JSONL 名称只保留在当前实现表与本映射的“取代”列，不作为回退路径。

**IPC／模型工具目标：**

存储单源化不机械更改 IPC canonical 名或模型工具 wire 名；变化落在 DTO 字段、逻辑引用、返回投影和 secondary effects。现有名称按下表保留并改义，生成 `bindings.ts`／JSON Schema 时同步删除旧字段，不留别名。

| 当前 IPC／工具名 | 目标命名与副作用 |
|---|---|
| `project_create` | 名称不变；初始化 `<project>/.ledger/ledger.db` 与项目 Policy 表，不再写 `.ledger/policy.json` |
| `project_import_file` | 名称不变；创建 `imported_file` 并写 `.ledger/imports/<hash>/<filename>`，返回契约使用 ImportedFile 身份／哈希，不再返回 `original/` 工作区路径 |
| `project_list_files` / `project_read_artifact` | 名称不变；Local files 与 Preview 改为 SQLite 投影，按 ImportedFile、GeneratedFile 当前版本、Transform 结果和独立 Diff 结果解析记录哈希 |
| `project.read` / `project.write` | canonical 与 wire 名不变；Generated 写入只接受逻辑相对路径，不接受 `generated/objects/` 物理路径，审计写 `tool_call` |
| `conversation_create` / `conversation_load` / `conversation_send_message` / `conversation_list_context_records` | 名称不变；读写 Conversation／审计 SQLite 表，不再写 `session.json` 或 JSONL；session 目录仅承担非 Parquet 文件 |
| `model_infer` / `model_*` | 名称不变；推理消息、上下文和工具审计入 SQLite，非 Parquet 输出仍归 session 内容；模型设置仍读写应用级 **`model.json`** |
| `connection_list` / `connection_save` / `connection_delete` / `connection_get_catalog` / `connection_discover` | 名称不变；Connection／Catalog 只读写 SQLite，删除 JSON 回退和 catalog 文件副作用 |
| `policy_get` / `policy_save_context` / `policy_revoke_grant` / `policy_revoke_connection_grant` | 名称不变；ProjectPolicy／PolicyGrant／ConnectionGrant 只读写 SQLite |
| `transform_list` / `transform_preview` / `transform_review_rows` / `transform_list_review_entries` | 名称不变；Transform DTO 删除 `result_ref`、以 `evidence_hash` 取代 `evidence_ref`，Review 写 `review_entry`，不再重写 `result.parquet` 或持久化 `review_counts` |
| `dataset_diff` / `dataset_list_diffs` / `dataset_preview_diff` / `dataset_delete_diff` | 名称不变；Diff DTO 删除 `result_ref`，统一按 `result_hash` 解析和回收 Parquet |
| `compute.run` / `snapshot_restore` / `snapshot_get_usage` | 名称不变；Run／Snapshot 元数据入 SQLite，文件副作用只保留 Run 日志、Snapshot 文件和 Generated 内容提交；`run` 不归并到 `task_run` |
| `connection.preview` / `http.fetch` / `connection.call` | canonical 与 wire 名不变；非 Parquet 会话产物仍写 `.ledger/sessions/<sessionId>/`，审计入 `tool_call`；连接 Preview 的临时 Parquet 统一进 `.ledger/parquet/tmp/` |

## 7. 进程与 OS 集成注册表

| 当前名 | surface / kind | axis / owner | consumers | 评审结论 |
|---|---|---|---|---|
| `ledger`（keychain service） | keychain / contract | component/credentials；service 名与 bundle-name 同值但独立登记 | `KeychainStore` | 保留 |
| `com.worldzhy.ledger` | OS bundle-id / contract | component/tauri-host | `src-tauri/tauri.conf.json:5`、签名/更新/Info.plist | OS 级唯一标识，永不变；不与 keychain service、scheme 合名 |
| `ledger`（`CFBundleName` / Tauri `productName`） | OS bundle-name / contract | component/tauri-host | `tauri.conf.json:3`、菜单栏/关于面板、`.app` 目录名 | 展示名，可本地化，不承担唯一性 |
| 动态 `credentialRef`（keychain account） | keychain / record | model 或 connection | model/connection credential IPC | 保留 opaque id，不加入业务前缀 |
| `oauth-access-token` | keychain / record | oauth | oauth status/refresh/logout | 保留；原 `nw-oauth-access-token`，NRM-05 已改名，service 恒为 `ledger` |
| `oauth-refresh-token` | keychain / record | oauth | token refresh/revoke | 保留；原 `nw-oauth-refresh-token` |
| `oauth-scope` | keychain / record | oauth | status/token persist | 保留；原 `nw-oauth-scope` |
| `oauth-expires-at-ms` | keychain / record | oauth | expiry/refresh | 保留；原 `nw-oauth-expires-at-ms` |
| `oauth-account-id` | keychain / record | oauth | AuthSnapshot | 保留；原 `nw-oauth-account-id` |
| `LEDGER_CONNECTOR_HOST_BIN` | env / contract | component/connector-host | connector client、E2E | 保留；binary 名差异见 NRM-05 |
| `LEDGER_TABULAR_ENGINE_BIN` | env / contract | component/tabular-engine | tabular client、workbench tests | 保留；原 `LEDGER_QUERY_BIN`，NRM-05 已改名（纯开发契约，无运行时行为） |
| `LEDGER_PYPI_INDEX` | env / contract | component/agent-runtime | dependency assembly | 保留 |
| `LEDGER_INPUT_PATH` / `LEDGER_INPUT_PATHS` / `LEDGER_OUTPUT_PATH` | env / Python script protocol | component/transform-runner；payload=data | `transform_runner.py` 设置，agent 生成的 Python 脚本读取；SQL 与宿主 executor 不消费 | 保留 |
| `LEDGER_HOME` | env / contract | component/store | 当前 ledger-db root | ADR-044 目标删除；随全局项目库与路径哈希寻址一并移除，不引入替代环境变量 |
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
| `com.worldzhy.ledger.owner`（container label） | container label / contract | component/agent-runtime | 四类容器统一打标；`reclaim_orphans` 按此 label 在启动时 `rm --force` 强杀残留 | 新增；与 bundle-id 同值，是 `--rm` 之外唯一的回收依据 |
| `/usr/local/bin/ledger-transform-runner.py` | image entrypoint / contract | component/transform-runner | `images/base/Dockerfile`、`TransformContainerRunner` | 保留；与宿主源码 `images/base/transform_runner.py` 对应 |
| `HOME` / `USERPROFILE` | env / external | external OS | 应用配置等路径展开；ADR-044 后不再用于定位项目 `ledger.db` | 不改外部标准词 |

## 8. 映射评审结论与执行门禁

**状态（2026-12-04 批次 B 完成 + ADR-036 域判据修订 + §2 复核裁决 + ADR-037 ETL 词汇闭合）**

| 条目 | 状态 | 证据 |
|---|---|---|
| NRM-01 | 已关闭 | ADR-035 定 `db.query → connection.query`；ADR-036 再改 `connection.query → connection.preview`、`data.query → dataset.transform`；IPC 侧由 NRM-12 定 `data_query → dataset_transform` |
| NRM-11 | 已关闭 | ADR-036 + 本批次纯改名提交：`data.extract→connection.extract`、`connection.query→connection.preview`、`data.query→dataset.transform`、`data.diff→dataset.diff`；`data` 域解散为 `dataset`；`POLICY_VERSION` 5→6；全量 `cargo test` + `tsc --noEmit` + `types:check` 通过 |
| NRM-12 | 已关闭 | ADR-036 补记 + `c74c037`（IPC 拆分）+ `9ee749c`（类型/目录下沉）：IPC `data_*` 11 项拆为 `connection_*`(5) / `dataset_*`(6)；8 个实现类型改名；`primitive/data/` 解散为 `connection/` `dataset/` `http/` `project/` + `shared.rs`；全量验证通过。批次 B 第 5 步（2026-12-04）：§2 剩余 57 项 IPC 目标名一次落地（`src-tauri` 9 文件、再生 `bindings.ts`、`api.ts` 46 处、事件 `conversation://event`），未上线不留旧别名 |
| NRM-13 | 已关闭 | ADR-037：`analysis` 归入 `transform`。`894e1d6` 接通 Declared 生产者（DAG executor 调用 `register_transform`），`5259858` 修保留引用，`81106d4` 词汇改名（`Analysis* → Transform*`、`.ledger/analyses → .ledger/transforms`、IPC `analysis_* → transform_*`），`765ad10` 合并形态落定为单表 `transform_run` + `kind`（AdHoc／Declared 共用登记与解析），`63e6760` 删除 `DatasetRef::QueryResult` 并把 `TransformInput` 收敛为 `{table, alias}`，`7a66d94` 前端文案收尾。`Review*` 名义保留（ADR-037 决策三）。§2.1 四个 `transform_*` IPC 目标名已由 `571a3bc` 落地，产品文案（任务模板 / 推理表单 / 工具标签 / 审批摘要）由 `8563c56` 收尾 |
| NRM-02 | 已关闭 | 删除死类型 `TaskRunOutcome`；注册表登记 `TaskRunRow/Dto`（resource/task_run）与 `RunRecord`（resource/run）为两个不同聚合 |
| NRM-03 | 已关闭 | `45fa6f6` |
| NRM-04a | 已关闭 | `63ed973` |
| NRM-04b | 已关闭 | `4284ff6`（保留能力，补进 schema） |
| NRM-05 | 已关闭 | (a) `nw-oauth-* → oauth-*` + ADR-026 dated addendum；(b) `LEDGER_QUERY_BIN → LEDGER_TABULAR_ENGINE_BIN`；(c) `connector-runtime` 不改（ADR-024 取代 ADR-018 规则） |
| NRM-07（测试部分） | 已关闭 | `dc6cff7` |
| NRM-08 | 已关闭 | 对齐 `prune` 语义：删行 + 无共享 hash 时删 blob；独立行为变更提交 |
| NRM-09 | 已关闭 | `c788ac5` |
| NRM-10 | 已关闭 | 删除 `reference` 表、`deliver-pending` 路径与守卫、`parquet.ref_count` 三函数；独立结构清理提交 |

### NRM-01 落位（ADR-035，ADR-036 增补）

ADR-035：`connection.query` 作用于外部 Connection，不建 QueryRecord，归 connection 域；IPC `data_query` 保留给新增的 `data.query`（本地 DatasetRef SQL，建 QueryRecord）。二者按"写入的聚合"正确分域，不再冲突。R18 原定 `db.query → data.query` 取消。

ADR-036 增补：复核发现 `query` 动词在两个工具上语义相反（`connection.query` 是预览探针无下游，`data.query` 是物化变换可被下游引用），且域前缀无运行时语义、组合靠 `DatasetRef` 句柄。故判据改为数据来源：`data.extract → connection.extract`（读外部 connection）、`connection.query → connection.preview`、`data.query → dataset.transform`、`data.diff → dataset.diff`，`data` 域解散为 `dataset`。

### NRM-02 落位

`TaskRunOutcome` 在全仓零生产/消费方，删除该类型与 `export-types.rs` 清单项，重新生成会删 `TaskRunOutcome.ts` 与 index 导出行，零运行时影响。注册表登记 `TaskRunRow/Dto`（resource/task_run）与 `RunRecord`（resource/run）为两个不同聚合，不再试图合并。

### NRM-05 落位（独立于 ADR-035）

(a) keychain account `nw-oauth-* → oauth-*`，service 恒为 `ledger`；ADR-026 第 47 行钉住旧键名，需加 dated addendum。未上线不做双读兼容；本机开发会掉登录态。

(b) `LEDGER_QUERY_BIN → LEDGER_TABULAR_ENGINE_BIN`（26 处，纯开发契约，无运行时行为），与 ADR-024 的 `query-worker → tabular-engine` 改名一致。

(c) `connector-runtime`（crate/进程）不改——它是 ADR-024 已接受的命名，取代 ADR-018 的 `-host` 规则；角色词（connector host）与实现 crate 名不同，注册表登记该区分，不做改名。

### NRM-08 落位

`delete_extraction` / `delete_diff` 当前只删 blob、保留行（悬空记录 = 行为缺口）。对齐 `prune` 语义：删行 + 无共享 hash 时删 blob；独立行为变更提交，带回归测试（watermark 的 `last_extraction_id` 变悬空软引用，当前无反查）。

### NRM-10 落位

三个独立遗留全部删除：
- SQLite `reference` 表（零 SQL 读写）
- `.ledger/deliver-pending/` 路径构造与存在性守卫（无 producer，审批态已在 `task_run_deliverable`）
- `parquet.ref_count` + `inc_ref / dec_ref / gc` 三函数（仅测试调用，`gc()` 一旦调用会删掉全部 blob = 陷阱函数）

独立结构清理提交，无运行时影响。

### NRM-11 落位（ADR-036）

域判据从 ADR-035 的"写入的聚合"修订为：数据面工具按**数据来源**分域（`connection` = 外部连接，`dataset` = 本地已物化 DatasetRef，`http` = 任意 URL 接入族例外）；对象域（project/task/skill/model）与执行域（compute）维持不变，三原则并存。

四个工具纯改名（行为/结构不变）：
- `data.extract → connection.extract`：读外部 connection，按来源归 connection 域；产物 ExtractionRecord + DatasetRef 不变，下游组合靠 DatasetRef 不受影响
- `connection.query → connection.preview`：它是预览探针（无 Record、无下游、CSV 会话产物、parquet 即写即删），`query` 动词从工具面退役
- `data.query → dataset.transform`：物化本地 DatasetRef 为新 DatasetRef，是变换不是查询
- `data.diff → dataset.diff`：仅域改名 data→dataset

`data` 作为工具面域前缀彻底消失。`POLICY_VERSION` 5→6。IPC 面由 NRM-12（ADR-036 补记）另行拆分。

### NRM-12 落位（ADR-036 补记，2026-12-03）

IPC 跟随来源判据，`data` 作为资源 namespace 同时退场：

| 归属 | IPC 目标名 | 现名 |
|---|---|---|
| connection | `connection_get_catalog` / `connection_discover` / `connection_extract` / `connection_list_batches` / `connection_delete_batch` | `data_catalog` / `data_discover` / `data_extract` / `data_batches` / `data_delete_batch` |
| dataset | `dataset_transform` / `dataset_diff` / `dataset_list_diffs` / `dataset_preview` / `dataset_preview_diff` / `dataset_delete_diff` | `data_query` / `data_diff` / `data_diffs` / `data_preview` / `data_preview_diff` / `data_delete_diff` |

- `data_query → dataset_transform`：与工具同名，因二者调用同一 `workspace::query`；`dataset_query` 会与 `dataset_preview`（不落记录）重新构成并置歧义，`query` 动词在 IPC 面同样退役。
- 接受 4 对跨面同名（`connection_discover`、`connection_extract`、`dataset_transform`、`dataset_diff`），依据 §0.1。
- 实现类型下沉：`DataDiscoverTool→ConnectionDiscoverTool`、`DataExtractTool→ConnectionExtractTool`、`DataCallTool→ConnectionCallTool`、`DbQueryTool→ConnectionPreviewTool`、`DataQueryTool→DatasetTransformTool`、`DataDiffTool→DatasetDiffTool`、`DataFetchTool→HttpFetchTool`、`RunCommandTool→ComputeRunTool`。
- 目录下沉：`tools/primitive/data/` 解散为 `connection/`（call/discover/extract/preview）、`dataset/`（transform）、`http/`（fetch）、`project/`（file）；跨域前导 `resolve`/`agent`/`table_ref_schema` 迁 `tools/primitive/shared.rs`，`destination`/`validate_extraction_retry` 归 `connection`。
- 边界：`business/orchestration/diff.rs` 只改类型名不移动文件——迁入 `primitive/` 属分层变更，不在纯改名范围。
- §1.1 原 `resource / data` 四行已拆为 `resource / connection`（Extraction/Watermark、Catalog 与逻辑数据契约）与 `resource / dataset`（`DatasetRef` + Query 记录、Diff 结果）。
- 提交拆分：① IPC 纯改名（handler + 注册表 + 生成 bindings + `api.ts` + 14 处 UI 调用 + session 契约测试字符串）② 实现类型/目录下沉 ③ 本表回填 hash 并关闭。均不夹带行为变化，未上线不做旧命令别名。

### NRM-13 落位（ADR-037，2026-12-04）

`analysis` 不匹配 ETL 任何一段，归入 `transform`：

- **判据**：三段是 E / T / L。`analysis` 无算子、不执行变换，`TaskAnalysisSpec` 只声明产出路径与复核要求；`register_from_run` 负责登记产物、算 `semantic_hash`、按 `requires_review` 生成复核状态。即产出契约 + 溯源 + 复核门，三样都是 T 的治理。
- **合并形态（2026-12-04 落定）**：单表 `transform_run` + `kind`。`AdHoc` = `dataset.transform`（`workspace::query`，`max_rows` 有值），`Declared` = DAG 节点（`node_id` / `parent_run_id` 有值）。两者共用 `.ledger/transforms/<id>/result.parquet` 与 `semantic_hash` 解析路径，故不需要两张表；`task_run` 不再承载变换记录。
- **复核**：`ReviewEntry` / `ReviewStatus` / `reviews.jsonl` / `_review_status` 行为不变（ADR-016），归属从独立资源视图降为 Declared 变换的复核状态。
- **改名清单（已完成）**：`AnalysisRecord` / `AnalysisAttempt` / `AnalysisFlowRef` / `AnalysisInput` / `AnalysisStatus` → `Transform*`；`AnalysisFlowRef` 与 `param_hash` 一并删除（记录已扁平化）；`TaskAnalysisSpec` 退化为 `task.provenance`；`.ledger/analyses/` → `.ledger/transforms/`；IPC `list_transforms` / `preview_transform` / `review_transform_rows` / `list_review_entries`。`QueryRecord` / `QueryInput` / `QueryStatus` / `QueryAttempt` / `query_run` 全部删除，即时 SQL 以 `TransformRecord(kind=AdHoc)` 登记。
- **前端**：`src/features/dataset/review-panel.tsx`（当前由 inspector 渲染）+ `dataset.review` i18n key 随域合并重定归属，不先做临时改名。
- **阻塞门禁**：`register_from_run` 生产零调用者 → Declared 变换无生产者。先接线并跑通 E→T(Declared)→review→L，再执行合并与改名；执行前不改名、不迁路径。
- **执行拆分**：① 引入 `kind` ② 类型改名 ③ IPC 改名 ④ 存储路径迁移（未上线不做兼容层）⑤ 前端与注册表同步。每批验证同 NRM-12。

### 建议执行顺序（批次 B）

1. **结构清理提交**：NRM-02（删 `TaskRunOutcome`）、NRM-10（删 `reference` 表 + `deliver-pending` 守卫 + ref_count 三函数），各带编译/生成物验证。
2. **行为修复提交**：NRM-08（`delete_*` 对齐 `prune` 语义），带回归测试。
3. **OS/component 提交**：NRM-05(a) keychain account + ADR-026 addendum、NRM-05(b) env 改名。(c) 不改。
4. **工具纯改名提交**：一次覆盖全部 12+1 个工具：canonical 名、PreparedCall.tool/target、schema properties、system prompt 中英文段落、policy 测试、audit 测试、i18n labels、wire 测试；`POLICY_VERSION` 4→5。目标名见 ADR-035 决策三。
5. **IPC 纯改名提交**：按最终 72 项映射更新 Rust handler、生成 bindings、`api.ts`、UI 调用和契约测试；按 namespace 分批提交，生成物单独再生并验证。其中 `data_*` 11 项按 NRM-12 的 `connection_*` / `dataset_*` 落点执行。
6. **注册表更新**：逐 Surface 目标名按 ADR-035 落地。
7. **批次 C（ADR-037，独立）**：已执行（`894e1d6` → `7a66d94`）。Declared 生产者接通、`analysis → transform` 域合并与改名完成；ADR-037 执行补记记录合并形态与偏差。

批次 A 7 个提交（`63ed973`–`f6b37ca`）保持未推送；批次 B 完成后分批推送，纯改名与行为变更严格分开。
