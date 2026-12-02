# 查询工作进程与本地 SQL 实施计划

## Context

当前 `ledger-query` 只支持记录级 Diff，表格预览仍由控制面直接读取，`.ledger/queries/<queryId>/result.parquet` 只有路径约定而没有生产能力。此次补全查询面：控制面继续负责路径解析、哈希校验、记录与原子提交；表格预览和本地分析 SQL 全部进入一次性查询工作进程，DuckDB 不进入控制面。现有 Diff 线协议、产品行为和 `ledger-tools` 对外 facade 保持兼容。

## 1. 抽取通用协议与 QueryWorker 客户端

- 扩展 `crates/ledger-core/src/data/worker.rs`：`WorkerRequest` 增加 `Preview`、`Query`；将成功信封泛化为 `WorkerEnvelope<T = WorkerDiffResponse>`，保持现有 `command/status` 字段及 Diff JSON 不变。
- 将 `ledger-tools/src/data/diff.rs` 中的 `run_worker`、`worker_binary` 抽为内部 `data/query_worker.rs`，提供类型化调用；`diff` 的公开签名和 manifest 行为不变。
- 保留 `LEDGER_QUERY_BIN`、当前可执行文件同级及父目录的查找顺序。统一处理启动失败、非零退出、畸形/过大响应、超时；超时必须 kill 并 reap，worker panic/崩溃只失败当前请求，不回退到控制面执行。
- 在 `ledger-query/src/main.rs` 按命令分发并序列化对应响应，复用现有 JSON stdin/stdout 单次请求模式。
- 测试：Diff golden JSON、成功/失败信封、缺失 binary、崩溃、畸形响应和超时；现有 Diff 测试不得静默跳过。

阶段提交：`Refactor query worker protocol and client`。

## 2. 将表格预览迁入工作进程

- 新增 `ledger-query/src/preview.rs`，复用 `ledger_batch::read_table_preview` 和现有单元格格式化逻辑，返回 `ArtifactPreview`。
- 修改 `ledger-tools/src/data/preview.rs`：CSV、TSV、XLS、XLSX、Parquet 分支改为 worker 调用；文本、非表格 JSON 与二进制识别留在控制面。保留 200 行、64 列、200 字符、Excel 64 MiB 和截断语义。
- `workbench::preview_table`、`preview_diff` 继续沿用现有入口，内部统一走 worker；`preview::read` / `read_internal` / `read_parquet` 的调用方式不变。
- 将格式兼容单测放到 worker，保留控制面路径权限、JSON/text 分派测试，并增加控制面到真实 worker 的集成测试。

阶段提交：`Move table previews into query worker`。

## 3. 接入受限 DuckDB 本地 SQL

- 在 `ledger-query` 中精确锁定 `duckdb` 版本并启用 bundled 能力，新增 `sql.rs`；引擎依赖只能出现在查询 worker 的依赖树中。
- `WorkerQueryRequest` 包含 SQL、`{ alias, path }[]`、结果路径和行数上限。别名采用严格标识符规则并拒绝重复；控制面和 worker 都校验。
- 支持单条只读 `SELECT`/`WITH`，包括 Join、Order By 和聚合。利用 DuckDB 的语句解析/类型信息拒绝多语句及 DML、DDL、COPY、ATTACH、PRAGMA、INSTALL/LOAD、CALL 等，不靠字符串前缀判断。
- 只允许读取请求声明的输入路径、写入当前 staging；关闭扩展自动安装/加载和不必要的外部访问。非 Parquet 工作区文件由 worker 通过 `ledger-batch` 规范化为 staging 内的临时 Parquet，控制面不解析表格。
- 默认/硬上限沿用现有查询的 10,000/50,000 行；以额外一行检测超限，返回 `TOO_LARGE` 并删除半成品，不静默截断。进程 deadline 由控制面客户端兜底。
- 结果写为 Parquet；空结果也保留 schema。通过 `ledger-batch` 校验可支持的规范类型并返回 schema、行数、字节数和 SHA-256，不支持的类型明确失败。
- 测试：单表查询、双输入 Join + Order By、空结果、CSV 输入、非法别名、多语句/写语句/未声明路径、超限及失败清理。

阶段提交：`Add read-only local SQL to query worker`。

## 4. 查询记录、原子提交与 DatasetRef 闭环

- 在 `ledger-core/src/data/types.rs` 增加 `QueryInput`、`QueryRecord`、`QueryStatus`、`QueryAttempt`。记录 SQL、命名输入、状态、结果元数据、错误码、initiator 和起止时间；不扩展 `RecordKind`，不新增 logicalHash。
- 在 `dataset/paths.rs`、`records.rs`、`listing.rs` 增加 query 目录/staging、manifest 读写和过期 staging 清理，复用 `new_record_id`、`commit_staging`、`store::hash_file`。
- 新增控制面 `data/query.rs`：先解析并校验所有 `DatasetRef`，再调用 worker；成功后复核结果哈希/schema，仅保留 `manifest.json` 与 `result.parquet` 并原子 rename。失败、超时或崩溃提交不含结果字段的失败记录，半成品不可见。
- 加强 `dataset/resolve.rs`：`QueryResult` 必须对应成功 manifest，并继续校验请求 SHA-256；随后现有 `preview_table` 与 Diff 可直接消费查询结果。
- `workbench` 增加手动查询编排，返回记录和仅用于展示的错误消息；不修改外部连接器 `db.query`。
- 端到端测试：extraction/workspace 输入 → SQL → QueryResult 预览 → 显式 key 的 QueryResult Diff；覆盖篡改、失败记录和 staging 清理。

阶段提交：`Persist immutable local query results`。

## 5. 最小桌面入口与完整验证

- 在 `src-tauri/src/data.rs` 增加 `data_query`，用共享 blocking 机制执行同步 worker 编排，并在 `src-tauri/src/lib.rs` 注册。
- 更新 core 类型导出清单，运行 `npm run types:generate`；在 `src/lib/api.ts` 增加类型化 `dataQuery`。
- 在现有 Data 页新增简洁 SQL 面板：从当前批次选择命名输入、编辑 SQL、运行并复用 `ArtifactPreviewPanel` 展示结果。仅增加本次查询状态，不做查询历史管理、删除、导出或 Agent 工具。
- `scripts/prepare-sidecar.mjs` 与 Tauri `externalBin` 已覆盖 `ledger-query`，无需重复造构建机制；验证 dev/release staging 和运行期查找即可。
- 每个阶段先跑相关测试再本地提交；不纳入既有未跟踪 `.trae/documents/*`，不改无关模块。

最终验证：

```bash
cargo fmt --all -- --check
cargo clippy --workspace --all-targets -- -D warnings
cargo build -p ledger-query -p ledger-connector-host
cargo test --workspace
npm run types:generate
npm run verify
npm run build
npm run sidecar:dev
npm run sidecar:release
```

另外执行一次真实桌面链路：选择两个批次，运行带 Join/Order By 的 SQL，检查结果预览；再以该 QueryResult 做 Diff，并确认杀掉 worker 后主进程仍正常、失败记录可见且无半成品。
