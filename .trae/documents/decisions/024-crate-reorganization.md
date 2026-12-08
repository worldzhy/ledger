# 024 crate 重组

- 状态：已接受（已实施；#17 `ledger-app` 已被 ADR-018 决策三 2026-12-02 修订移除）
- 日期：2026-11-28
- 取代：ADR-023 的最终状态（orchestration 作为单一 crate 存在）
- **修订（2026-12-08）**：ADR-029 显式取代本文“主进程不链接 sqlx”的禁令，仅允许 `ledger-db` 在主进程使用 SQLx SQLite；`aws-sdk` / `duckdb` 以及 SQLx 的 MySQL/PostgreSQL 后端仍禁止进入主进程依赖树。

## 背景

ADR-023（commit `d8b3dc1`）把 `ledger-data` 重命名为 `ledger-orchestration`，解决了"data"命名与"编排"职责错配的问题。但重命名只改了名字——orchestration 作为单一 crate 仍混杂多个不同域的职责：

- **数据面前置解析**（access.rs：connection/auth/resource/cursor 校验）
- **connector 代理**（connector_client.rs：spawn 子进程、wire 收发）
- **工作区产物索引**（dataset/：路径、manifest、引用追踪）
- **流程编排**（extraction/diff/query/preview/write_back/analysis）
- **agent 上下文**（context/：工作区扫描、敏感格式识别）
- **运行派生**（graph.rs/tasks.rs：从 RunRecord/AnalysisRecord 派生图与可重复任务）

expert-review-2026-11-28-round7 逐项取证发现：这些域的依赖方向、消费者、读写模式各不相同，单 crate 让"谁依赖谁"变得不透明。

同时取证确认当时的核心架构约束：**主进程不链接 sqlx / aws-sdk / duckdb**。重依赖只存在于被 spawn 的独立进程（connector-runtime / tabular-engine）。2026-12-08 起，SQLx SQLite 例外以 ADR-029 的显式修订为准；其余重依赖边界不变。

## 拆分原则

1. **路径共享，业务归消费者**：`.ledger/` 路径函数是纯函数（零 I/O、零状态），天然适合共享；读写业务逻辑归调用它的流程。
2. **按数据域划分，不按 UI 卡片划分**：graph/tasks 消费 RunRecord 与 AnalysisRecord，是 workbench 的派生，不是 agent-runtime 的一部分。
3. **消除 crate 级循环依赖**：catalog 与 workbench 互相调用（catalog 的 prune/ensure_not_referenced 要查 analysis 引用），拆分前必须脱钩。

## 决策：按域重组为多 crate

| # | crate | 来源 | 职责 | 依赖轻重 |
|---|-------|------|------|---------|
| 1 | `ledger-error-codes` | 原 codes | 错误码词汇表 | 轻 |
| 2 | `ledger-types` | 原 core + scalar | 核心类型 + cell 格式化 | 轻 |
| 3 | `ledger-parquet-io` | 原 batch | Parquet 字节读写 | 中 |
| 4 | `ledger-connector-protocol` | 不动 | connector wire 纯类型 | 轻 |
| 5 | `ledger-tabular-protocol` | 原 query-protocol | tabular wire 纯类型 | 轻 |
| 6 | `ledger-connector-client` | orchestration 拆出 + 并入 access.rs + connection 元数据原语 | 主进程 connector 代理 + 前置解析（connection/credential/resource 校验）+ connection 元数据路径（`connection_dir`）+ schema 目录读写（`catalog_file`/`read_catalog`） | 轻 |
| 7 | `ledger-tabular-client` | orchestration 拆出 | tabular-engine 轻量客户端 | 轻 |
| 8 | `ledger-connector-runtime` | 原 connector-host | 远端数据库代理独立进程 | **重**（sqlx/aws-sdk/reqwest） |
| 9 | `ledger-tabular-engine` | 原 query-worker | 本地 parquet 计算独立进程（SQL/diff/preview） | 中（duckdb） |
| 10 | `ledger-agent-runtime` | agent+engine 合并 | 对话循环 + 容器执行 | 中 |
| 11 | `ledger-agent-tools` | 原 tools | agent 工具适配 | 轻 |
| 12 | `ledger-settings` | orchestration 拆出 config/credentials/policy | 设置面板 | 轻 |
| 13 | `ledger-parquet-catalog` | dataset 中 parquet 产物部分 + analysis 存储层 | 四类 parquet 产物（extraction/diff/query/analysis）的路径、manifest、清单、引用追踪、哈希校验 | 轻 |
| 14 | `ledger-workspace` | orchestration 拆出流程编排 + graph/tasks + watermark 原语与业务（read/write_connection_watermarks、get_watermark/upsert_watermark）+ locks | 工作台（extraction/diff/query/preview/write_back/analysis 编排） | 中 |
| 15 | `ledger-agent-context` | orchestration/context + sensitive_format | agent 上下文渲染 + 敏感格式识别 | 轻 |
| 16 | `ledger-file-reader` | ledger-table/reader.rs | 本地文件格式读取原语（CSV/XLSX/JSON/Parquet） | 中（calamine） |
| 17 | `ledger-app` | 不动 | Tauri 装配 | 中 |

## 关键决策链

| # | 决策 | 理由 |
|---|------|------|
| 1 | access.rs 前置解析并入 connector-client | access.rs 是"调用 connector 前的前置准备"（connection/credential/resource 校验），与 connector-client 同属数据面入口。2026-11-28 执行：前置解析部分移入 connector-client/src/access.rs；watermark 读取直接复用 workbench::watermarks::get_watermark，不再设 stored_watermark 包装（"stored"是错误命名轴——watermark 本来就是持久化的） |
| 2 | watermark（原 cursor）整体归 workbench + 命名解耦 | 取证推翻"拆两半"：stored_cursor 的全部三个调用点（workbench.rs、tools/data/extract.rs 两处）都是 extraction 流程，没有"增量查询"读端。watermark 是 extraction 的续跑状态——extraction 开始读 watermark_before、完成后写 watermark_after，读写同属 extraction 子域。命名解耦：(a) `cursor`→`watermark`，cursor 在数据库语义里指结果集指针，这里实际是增量抽取的续跑水位线（watermark 是数据同步领域标准词）；(b) 文件改名 `cursors.json`→`watermarks.json`；(c) 分层——watermarks 的纯文件 IO 原语（`read_connection_watermarks`/`write_connection_watermarks`）连同 `watermarks_file` 路径归 workbench（消费者只有 extraction，不独立成 crate），业务操作（`upsert_watermark` 内部 read→改→write，`get_watermark` 按 key 取单条）也归 workbench |
| 3 | locks→workbench | ResourceLocks 只服务 extraction 的按 (connection, resource) 互斥 |
| 4 | workspace-paths 并入 workspace-catalog | 算路径和管索引是同一域（产物位置与清单）；拆两个 crate 会造成写端调 paths、读端调 resolve 的人为不对称 |
| 5 | analysis 存储层移进 catalog | referenced_by_analysis 与 referenced_by_diff/referenced_by_query 模式完全相同（扫 manifest 查引用），历史上被人为分到两处；移进 catalog 消除 catalog→workbench 反向依赖 |
| 6 | graph+tasks→workbench | 两者消费 RunRecord/AnalysisRecord（派生函数），不是产生记录；create_from_run 直接调 analysis::register_from_run |
| 7 | query.rs 并入 workbench | query 与 diff/preview 共享 query_worker 客户端，同属本地 tabular 操作编排；独立成 crate 会拆散这组 |
| 8 | context→agent-context | context 的唯一消费者是 agent 对话循环和 model.infer 工具 |
| 9 | ledger-table 拆散 | reader.rs→file-reader，profile.rs 统计→workbench，sensitive_format→agent-context，scalar→types |
| 10 | connection 元数据不独立成 crate | 原拟 `ledger-connection-state`（connection_dir + catalog_file + watermarks_file）。取证发现两块原语各有唯一消费者：`catalog_file`/`read_catalog` 的消费者是 connector-client 前置校验 + discover，`watermarks_*` 的消费者只有 workbench/extraction。合并方案：connection 元数据路径（`connection_dir`/`connections_root`）+ schema 目录读写（`catalog_file`/`read_catalog`）归 connector-client（"关于 connection 的一切"同域）；watermarks 原语（`watermarks_file`/`read/write_connection_watermarks`）归 workbench（extraction 状态，复用 connector-client 的 `connection_dir`）。不独立成 crate |
| 11 | parquet-catalog 从 workspace-catalog 拆出 | 原 `ledger-workspace-catalog` 装了 parquet 产物索引 + connection 元数据两块。拆为 `ledger-parquet-catalog`（四类 parquet 产物的路径/manifest/清单/引用/哈希校验）+ connection 元数据归 connector-client（见决策 #10）。write_back_pending 是 write-back 自己的运行时状态，归 workbench/write_back 模块内部，不进任何索引 crate |

## 依赖方向（脱钩后）

```
workspace        ──→ parquet-catalog     （单向：落产物、读 manifest、查引用、prune）
                 ──→ connector-client   （已有依赖：extraction 需要 client；复用 connection_dir 拼 watermarks_file）
connector-client──→ settings            （config/credentials；access.rs 前置解析需要读 connections.json 和 CredentialStore）
parquet-catalog    （不反向依赖 workbench）
```

parquet-catalog 是 `.ledger/` 下四类 parquet 产物（extraction/diff/query/analysis）的统一索引层；connection 元数据（connection_dir / catalog_file / watermarks）按消费者归 connector-client 与 workbench，不独立成 crate。

## 取代

ADR-023 完成了 `ledger-data` → `ledger-orchestration` 的重命名（已实施），但 orchestration 作为单一 crate 的最终状态被本 ADR 推翻——orchestration 不再作为独立 crate 存在，按域拆为上表 17 个 crate。ADR-023 的重命名决策在历史路径上有效。

## 迁移记录（已实施）

1. 改名先行：codes→error-codes、batch→parquet-io、connector-host→connector-runtime、query-worker→tabular-engine、query-protocol→tabular-protocol
2. watermark 改名：`ExtractionCursor`→`ExtractionWatermark`、`cursors.json`→`watermarks.json`、`load_cursors/save_cursor`→`read_connection_watermarks/write_connection_watermarks/upsert_watermark/get_watermark`
3. ledger-table 拆散：reader.rs→file-reader、profile.rs 统计→workbench、sensitive_format→agent-context、scalar→types
4. dataset/ 拆分：parquet-catalog（四类产物的路径 + listing + records + resolve）；connection 元数据路径（connection_dir/connections_root）与 schema 目录读写（catalog_file/read_catalog）归 connector-client；watermarks 原语（watermarks_file/read/write_connection_watermarks）归 workbench
5. analysis 存储层移进 parquet-catalog：`analyses_root()`/`analysis_dir()`/`list()`/`load()`/`referenced_by_analysis()`/`prune_analyses()` 归 parquet-catalog
6. ledger-settings 拆出：config/credentials/policy 从 orchestration 抽出
7. ledger-tabular-client 拆出：query_worker.rs 从 orchestration 抽出
8. ledger-connector-client 独立 + access.rs 拆分：connector_client.rs 从 orchestration 抽出；access.rs 的 connection/credential/resource 校验并入 connector-client；connection 元数据原语（connection_dir/catalog_file/read_catalog）一并归入；`get_watermark`/`upsert_watermark` 挪到 workbench/extraction
9. agent+engine 合并为 agent-runtime
10. graph+tasks 移进 workbench
11. context 独立为 agent-context
12. `cargo test --workspace` + `npm check` + `npm test` + `fmt:check` 全量验证
