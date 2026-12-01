# 数据接入工作台实现计划

## Context

数据接入后端已具备连接、目录发现、Parquet 抽取、记录级 diff 与引用保护（P1–P5），但入口只有会话里的 `data.*` 工具；前端只有设置页的连接增删改。用户无法自行浏览目录、触发抽取、查看批次与 diff。本次把已有能力接到一个独立的「数据」标签页，不新增连接器、不改抽取/对比语义。

已确认决策：

- 工作台直接调用 `ledger-tools` 的 `discovery`/`extraction`/`diff`，不经过 `Registry::plan` 审批层。点击本身就是意图；抽取与 diff 的 manifest 以 `initiatedBy = manual` 记录来源，不写会话转录，也不写 `tool-calls.jsonl`。
- 抽取与对比采用同步命令 + 前端忙碌态；不提供取消，失败后重新拉列表恢复。
- 范围：连接 → 目录 → 资源 → 抽取批次 → 结果预览 → 批次间 diff → 删除未被引用的批次/diff。
- 非目标：调度器、CDC、分页、后台任务、工作区文件与查询结果作为 diff 输入、Snowflake 实号验收。

## 1. 类型与 Parquet 读取

`crates/ledger-core/src/data/types.rs`

新增展示型读模型（带 `TS + JsonSchema`）：

```rust
pub struct ExtractionBatchSummary {
    pub extraction_id: String,
    pub connection_id: String,
    pub resource: String,
    pub write_mode: WriteMode,
    pub status: ExtractionStatus,
    pub row_count: u64,
    pub bytes: u64,
    pub primary_key: Vec<String>,
    pub files: u64,
    pub logical_hash: String,
    pub started_at: String,
    pub finished_at: String,
    pub table: DataSetRef,          // 供预览与 diff 选择直接复用
}
```

- `ExtractionRecord` 含 `serde_json::Value` 游标且未派生 `TS`，不作为导出类型；summary 隔离掉游标与文件明细。
- diff 列表直接返回已导出的 `DiffRecord`，不新增包装类型；结果文件固定为 `<diffId>/result.parquet`，预览命令按 `diffId` 解析并校验 `resultHash`。
- 同步修改 `crates/ledger-core/src/bin/export-types.rs` 的 `TYPES` 与 `export_all`/`write_schema` 列表，加入 `ExtractionBatchSummary`。

`crates/ledger-batch/src/lib.rs`

- 新增 `pub fn read_table_limit(path: &Path, max_rows: usize) -> Result<(Vec<ColumnSchema>, Vec<Row>, bool), BatchError>`，用 `ParquetRecordBatchReaderBuilder::with_limit`，返回是否截断。
- `read_table` 委托 `read_table_limit(path, usize::MAX)`，保持现有调用方不变。

## 2. `ledger-tools` 读取与清理

`crates/ledger-tools/src/dataset.rs` 新增：

- `read_catalog(workspace, connection_id) -> Result<Option<Catalog>, ToolError>`：读 `connections/<id>/catalog.json`，不存在返回 `None`。
- `list_extractions(workspace, connection: Option<&str>, resource: Option<&str>, limit: usize) -> Result<Vec<ExtractionBatchSummary>, ToolError>`：扫描 `extractions/<conn>/<resource>/<id>/manifest.json`，跳过 `_staging`，按 `started_at` 倒序，默认上限 50；过滤以 manifest 字段为准，不解码目录名。
- `list_diffs(workspace, limit: usize) -> Result<Vec<DiffRecord>, ToolError>`：扫描 `diffs/<id>/manifest.json`，跳过 `_staging`，按 `started_at` 倒序。
- `resolve_diff_result(workspace, diff_id) -> Result<PathBuf, ToolError>`：读取 manifest，要求 `status = succeeded` 且有 `result_hash`，文件存在且哈希一致。
- `delete_extraction(workspace, &DataSetRef) -> Result<(), ToolError>`：先 `ensure_not_referenced`，只允许 `ExtractionBatch`，再 `remove_dir_all`。
- `delete_diff(workspace, diff_id) -> Result<(), ToolError>`：只删 diff 目录，不触碰其输入。

`crates/ledger-tools/src/preview.rs`

- `tools::db::cell` 改为 `pub(crate)`。
- 新增 `read_parquet(path: &Path, display: String, max_rows: usize) -> Result<ArtifactPreview, ToolError>`：`read_table_limit` + 复用 `cell` 格式化，`PreviewKind::Table`，`truncated` 透传。
- 不复用 `preview::read`：它只接受工作区相对路径并拒绝 `.ledger`；批次与 diff 预览由 `dataset` 解析、验哈希后直接传绝对路径。

## 3. 新增 `ledger-tools/src/workbench.rs`

把「连接解析 + 凭证 + 校验 + 调用」集中到一个可单测模块，Tauri 层只做参数转交。

- `pub async fn discover(workspace, connection_id, client: &dyn ConnectorClient, credentials: &dyn CredentialStore) -> Result<Catalog, ToolError>`
  - `config::load_connections` → `store::find` → `tools::db::wire_connection`（同 crate，保持 `pub(crate)`）
  - 凭证从 `credentials.get(&profile.credential_ref)` 读取；HTTP 允许空凭证
  - 调 `extraction::discover(workspace, &connection, client, &auth)`
- `pub async fn extract(workspace, connection_id, resource, client, credentials) -> Result<ExtractionBatchSummary, ToolError>`
  - 无 catalog 或无该资源 → `RESOURCE_NOT_FOUND`
  - 游标取 `dataset::load_cursors` 中同 `(connection, resource)` 的条目
  - `extraction::extract`，`Initiator::Manual`、`retry_of = None`、`task_run_id = None`
- `pub fn diff(workspace, left: DataSetRef, right: DataSetRef, key_columns: Option<Vec<String>>) -> Result<DiffOutcome, ToolError>`
  - `diff::diff`，`Initiator::Manual`
- `pub fn preview_table(workspace, table: &DataSetRef) -> Result<ArtifactPreview, ToolError>`：`dataset::resolve_data_set_ref` → `preview::read_parquet`（200 行，显示名为工作区相对路径）
- `pub fn preview_diff(workspace, diff_id) -> Result<ArtifactPreview, ToolError>`：`dataset::resolve_diff_result` → `preview::read_parquet`
- 列表与删除直接转调 `dataset::*`。

不引入审批与审计写入；`ExtractionRecord.initiated_by` / `DiffRecord.initiated_by` 是来源权威记录。

## 4. Tauri 命令

新建 `src-tauri/src/data.rs`，在 `src-tauri/src/lib.rs` 注册 `mod data;` 并加入 `invoke_handler`。全部返回 `Result<T, String>`，错误用 `ToolError::to_string()`。

| 命令 | 参数 | 返回 |
| --- | --- | --- |
| `data_catalog` | `connectionId` | `Option<Catalog>` |
| `data_discover` | `connectionId` | `Catalog` |
| `data_extract` | `connectionId`, `resource` | `ExtractionBatchSummary` |
| `data_batches` | `connectionId?`, `resource?` | `Vec<ExtractionBatchSummary>` |
| `data_diff` | `left: DataSetRef`, `right: DataSetRef`, `keyColumns?` | `DiffAttempt`（记录 + 失败消息，成功或失败都返回） |
| `data_diffs` | — | `Vec<DiffRecord>` |
| `data_preview` | `table: DataSetRef` | `ArtifactPreview` |
| `data_preview_diff` | `diffId` | `ArtifactPreview` |
| `data_delete_batch` | `connectionId`, `resource`, `extractionId` | `Vec<ExtractionBatchSummary>` |
| `data_delete_diff` | `diffId` | `Vec<DiffRecord>` |

实现要点：

- 连接列表与测试继续用已注册的 `conversation::connections` / `test_connection`，不重复。
- `workspace_of` 在 `conversation.rs` 内，提升为 `pub(crate)` 后在 `data.rs` 复用；不复制工作区解析。
- `data_discover` / `data_extract` 使用 `state.connector` 与 `KeychainStore::new()`。
- 删除命令在 `state.workspace_lock` 下执行；发现/抽取依赖 `dataset::ResourceLocks` 的按连接/资源互斥，不占工作区锁。
- diff 不依赖 connector；`ledger-query` 缺失时 `diff::diff` 返回失败记录，命令仍返回该记录，由界面展示 `errorCode` 与消息。

## 5. 前端

新增 `src/features/data/`：

```text
data-view.tsx            // 布局：连接列表 + 目录/批次/对比三段
use-data-workbench.ts    // 全部异步状态与 api 调用
connection-picker.tsx    // 连接选择与刷新
catalog-panel.tsx        // 资源表：名称、类型、写模式、主键、Refresh
batch-panel.tsx          // 选中资源 → 抽取按钮；批次表：状态、行数、字节、时间、预览、删除
diff-panel.tsx           // 两个批次选择 + 可选键列 + 运行；历史 diff 表与结果预览/删除
```

- `use-data-workbench` 持有 `connections`、`selectedConnectionId`、`catalog`、`batches`、`diffs`、`preview`、`busy`、`error`；面板只保留临时 UI 状态。
- 预览复用 [`ArtifactPreviewPanel`](file:///Users/worldzhy/src/ledger/src/features/run/artifact-preview-panel.tsx)。
- 删除被引用批次时展示 `READ_BUSY` 原文，并提示先删除 diff。
- `src/lib/api.ts` 新增 10 个 `invoke` 封装，签名与命令表一致，类型来自 `@/lib/generated`。
- `src/lib/labels.ts` 增加 `resourceKindLabel`、`writeModeLabel`、`extractionStatusLabel`、`diffStatusLabel`、`tableRefLabel`。
- `src/App.tsx`：`view` 扩展为 `"run" | "chat" | "data"`，顶部导航加「数据」，主区渲染 `<DataView disabled={disabled} />`。

## 6. 测试与验收

Rust：

- `dataset`：列表跳过 `_staging`、时间倒序、limit、按连接/资源过滤；`delete_extraction` 被 diff 引用时报 `READ_BUSY`；`resolve_diff_result` 在结果被改后报 `INPUT_CHANGED`。
- `workbench`：复用 `extraction.rs` 的 `FakeClient` 模式，覆盖 discover 写 catalog、extract 返回行数/字节并推进游标、无 catalog 报 `RESOURCE_NOT_FOUND`、两次抽取后 diff counts 正确。
- `preview`：Parquet 预览列名与单元格、超过行数上限时 `truncated = true`。
- `tests/connector_end_to_end.rs` 追加真实 SQLite 路径：discover → extract → `list_extractions` → `preview_table`，断言 `PreviewKind::Table`。

前端：

- `npm run check` 覆盖新类型与 api 封装；无测试框架，不引入。

验证命令：

```bash
cargo fmt --all -- --check
cargo clippy --workspace --all-targets -- -D warnings
cargo test --workspace
npm run types:generate
npm run verify
npm run build
```

手工冒烟：配置 SQLite 连接 → 数据页刷新目录 → 抽取 → 预览表 → 再抽取一次 → 批次间 diff；若本机无 `ledger-query`，确认失败记录与错误消息可见，且删除输入仍被拒绝。

## 7. 实施顺序（每阶段一次本地提交）

1. `ledger-core` summary 类型与导出；`ledger-batch::read_table_limit`；`dataset` 列表/读取/删除/差分结果；单测。
2. `workbench.rs` 与 `preview::read_parquet`；单测。
3. `src-tauri/src/data.rs` 与 `lib.rs` 注册；`workspace_of` 可见性调整。
4. `npm run types:generate`；`api.ts`、`labels.ts`。
5. `src/features/data/*` 与 `App.tsx` 导航；接预览与删除。
6. 端到端测试与全量验证。

## 风险

- `ledger-query` 不存在时 diff 只有失败记录，界面不得把它显示为空 diff。
- Parquet 必须限行读取，避免大批次预览占满内存。
- 批次/diff 结果在 `.ledger` 下，预览不能走 `commands::read_artifact`，必须由后端解析并验哈希。
- 目录扫描无分页，先限制 50 条；超大工作区后续再加过滤与分页。
- 抽取与快照恢复互斥：抽取进行时禁用恢复入口（沿用 `disabled`），但不持有 `workspace_lock`。
