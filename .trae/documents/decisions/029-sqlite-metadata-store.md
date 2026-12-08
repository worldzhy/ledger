# 029 元数据存储：每项目一个 SQLite，parquet 文件按内容寻址统一存放

- 状态：已实施（2026-12-01）
- 日期：2026-11-29
- 取代：ADR-024 的“主进程不链接 sqlx”禁令（2026-12-08 显式修订，仅限 `ledger-db` 的 SQLx SQLite；其余重依赖禁令不变）
- **修订（2026-11-30）**：表名 `apply_run` 已改名为 `deliver_run`（ADR-030），对应字段 `apply_run_id` 改为 `deliver_run_id`，Rust 类型 `ApplyRunRow` 改为 `DeliverRunRow`。本文正文涉及 `apply_run` / `Apply` 的命名均为旧称，以 ADR-030 为准。
- **修订（2026-12-01）**：`analysis_run` + `deliver_run` 两表合并为 `task_run` 单表（phase 字段区分 exploring / deliverable）；`task` 表加 `status` 列（exploring / deliverable / archived）；`DeliverPreview` → `RowImpact`；审批状态从 pending JSON 文件收敛进 `task_run` 行（`status = awaiting_confirmation`）。本文表清单与状态行已同步为当前口径。
- 相关：ADR-028（任务单向性、数据产物与 snapshot 的区分）、ADR-014（事件/聚合/记录）、ADR-006（运行留痕）、ADR-030（Deliver 系统层命令名）、ADR-032（parquet 统一存储）
- 依据：2026-11-29 用户拍板；2026-12-01 task_run 合并定稿

## 背景

当前所有元数据以 `manifest.json` 文件形式散落于 `.ledger/<entity>/<id>/` 目录：

```
.ledger/
  extractions/<conn>/<resource>/<id>/manifest.json
  analyses/<id>/manifest.json
  diffs/<id>/manifest.json
  queries/<id>/manifest.json
  snapshots/<sha256>.parquet          ← 唯一内容寻址的
```

痛点：

1. **引用查询靠扫目录**——`referenced_by_diff` / `referenced_by_analysis` 遍历全部 manifest 找引用关系，O(n) 文件扫描。
2. **垃圾回收无索引**——删除孤儿 parquet 时需要扫全部 manifest 建反向索引。
3. **过程噪音被固化**——queries / diffs 是"临时试一下"的过程，但当前也落地了 manifest + result.parquet，违反 ADR-028"过程不固化"的原则。
4. **`.ledger` 壳层多余**——ledger 是纯数据处理项目，项目目录本身就是数据目录，多一层 `.ledger/` 空壳。

## 决策

### 决策一：每项目一个 SQLite

```
~/.ledger/projects/<project_path_hash>/
  ├── ledger.db              ← SQLite：所有元数据
  └── parquet/               ← 文件系统：所有 parquet blob（内容寻址）
```

- **全局根目录**：`~/.ledger/`（隐藏目录，与 `.git` / `.npm` / `.cargo` 惯例一致）
- **项目自动创建**：打开用户选择的项目目录后，系统按 canonical project path 的 SHA-256 建立存储目录；显示名不参与存储身份，同名目录不会共享数据库
- **身份校验**：存储目录的 `project-path` sidecar 记录 canonical path；再次打开时必须匹配，避免哈希配置错误时静默串库
- **范围修正**（2026-11-30 用户拍板）：只有 `ledger.db` + parquet blob store 走全局根；policy.json / connections.json / model.json / runs / sessions / skills 仍留在 `project_dir/.ledger/`

### 决策二：parquet 文件按内容寻址统一存放

所有 parquet 文件（snapshot、extraction 结果、analysis 结果、dag 产物）统一存放在 `parquet/` 目录，文件名 = `<sha256前12位>.parquet`。

- **天然去重**：同一批数据只存一份（snapshot 和 dag 产物如果内容相同，共享同一个 blob）
- **垃圾回收**：定期扫描 `parquet/`，删除 `ledger.db` 里没有任何引用的孤儿 blob
- **db 只存元数据**：manifest 的内容（schema / row_count / status / timestamps）全部进 db 表，不再有 manifest.json 文件

### 决策三：过程结果落地为表（2026-11-30 修正）

原决策是 queries / diffs 不落地、实时算。实施时改为落地为 `query_run` / `diff_run` 表，原因：
- 过程结果需要被引用校验（retry / re-apply 时校验 blob hash）
- 垃圾回收需要知道哪些 parquet blob 被引用

- **queries**：结果落地为 `query_run` 表 + parquet blob
- **diffs**：结果落地为 `diff_run` 表 + parquet blob

### 决策四：表名对称（2026-12-01 修订）

- `analyses` → `task_run`（phase = exploring；一次探索期运行的过程记录）
- `apply` / `deliver` 从 `RunRecord` 的字段 → `task_run`（phase = deliverable；一次写回执行）
- `mirror` → `analysis_dag`（DAG 定稿产物，不是凭空的"镜像"）
- `watermark` → `extraction_watermark`（明确是增量提取的水位线）

原 2026-11-29 版本拆为 `analysis_run` + `apply_run` / `deliver_run` 两表；2026-12-01 定稿合并为 `task_run` 单表（用户感知的一次动作不再被技术实现切开）。

### 决策五：表名单数

表名 = 领域实体名，与 Rust struct 单数风格一一对应（`ExtractionRecord` → `extraction`），不用复数。单数不是 SQL 规定，是"表名 = 领域实体名、无翻译成本"的最标准方式。

### 决策六：主进程 SQLx SQLite 例外（2026-12-08）

ADR-029 的每项目元数据库需要事务、外键与跨表引用查询；其实现天然位于 Tauri 控制平面。为嵌入式本地 SQLite 再引入 sidecar/IPC 只会增加进程生命周期与失败模式，并不能带来远端 connector 或 DuckDB 那种重计算/外部服务隔离收益。因此显式取代 ADR-024 的 SQLx 全面禁令，允许主进程通过 `ledger-db` 链接 SQLx SQLite。

例外边界：

- 只允许 SQLx 的 SQLite 后端；MySQL/PostgreSQL 仍归 connector runtime。
- `aws-sdk` 与 `duckdb` 禁令不变，不得进入 `ledger` 主进程依赖树。
- `.github/workflows/verify.yml` 对 `cargo tree -p ledger --prefix none` 执行依赖白名单门禁，防止例外扩散。

## 表清单（11 张，全部单数）

| # | 表名 | 是什么 | 关键外键 | 实现状态 |
|---|---|---|---|---|
| 1 | `connection` | 连接配置 | — | ✅ 已实施 |
| 2 | `extraction_watermark` | 增量提取的水位线 | `connection_id` → `connection` | ✅ 已实施 |
| 3 | `extraction` | 从客户库读出的批次 | `connection_id` → `connection`；`content_hash` → `parquet` | ✅ 已实施 |
| 4 | `task_run` | 一次 task 执行留痕（合并 analysis_run + deliver_run）。`phase` 字段区分：exploring（dry_running/ready/cancelled）或 deliverable（running/awaiting_confirmation/completed/failed/cancelled） | `task_id` → `task`（可空，exploring 期未落 task 行前）；`result_hash` / `evidence_hash` → `parquet`；`source_dag_id` → `analysis_dag` | ✅ 已实施（2026-12-01） |
| 5 | `analysis_dag` | DAG 定稿产物 | `blob_hash` → `parquet`；`source_task_run_id` → `task_run` | ⚠️ 预留 schema，功能待开发 |
| 6 | `backup` | ADR-032 统一 blob store 上的 before-image 引用（`file_hash` / `rows_hash` / `task_run_id` / `target_table`） | `file_hash` → `parquet`；`task_run_id` → `task_run`（可空，dry-run 未落 task_run 前） | ✅ 已实施（2026-12-01） |
| 7 | `parquet` | 统一 parquet 内容寻址索引 | —（被所有表引用） | ✅ 已实施 |
| 8 | `reference` | 多对多引用关系（替代目录扫描） | 多对多 | ⚠️ 预留 schema，功能待开发 |
| 9 | `task` | 一次任务立项（会话=任务窗口，ADR-028 定稿）；非「可重复执行的冻结任务」——那是已被 ADR-028 推翻的旧概念，代码里的 `RepeatableTask` 是待重构的旧实体。`status` 列：exploring / deliverable / archived | —（自引用 `derived_from_task_id` 已移除） | ✅ 已实施 schema（2026-12-01 加 status 列），语义待对齐 ADR-028 |
| 10 | `diff_run` | 两个批次的对比结果 | `result_hash` → `parquet` | ✅ 已实施 |
| 11 | `query_run` | 本地 SQL 查询结果 | `result_hash` → `parquet` | ✅ 已实施 |

## 主链路血缘

```
客户库
  │
  ▼ extraction（从客户库读出）
  │
  ▼ task_run（phase=exploring：跑 DAG 试一版，dry_running→ready/cancelled）
  │
  ▼ analysis_dag（DAG 定稿产物，task 从 exploring 转 deliverable）
  │
  ▼ task_run（phase=deliverable：真跑定稿 DAG + 真写回，dry_running→awaiting_confirmation→running→completed/failed/cancelled）
  │
  ▼ 客户库
```

## 被砍掉的实体

| 实体 | 原形态 | 新定位 |
|---|---|---|
| `query` manifest | `.ledger/queries/<id>/manifest.json` | 落地为 `query_run` 表（见决策三修正） |
| `diff` manifest | `.ledger/diffs/<id>/manifest.json` | 落地为 `diff_run` 表（见决策三修正） |
| `.ledger/` 壳层 | 项目目录下的 `.ledger/` 子目录 | 部分保留：只有 ledger.db + parquet 走全局根，其余仍在 `.ledger/`（见决策一修正） |

## 与 ADR-028 的关系

本 ADR 是 ADR-028 的存储层落地：
- ADR-028 定义了"数据产物"概念（DAG 产出物）→ 本 ADR 落地为 `analysis_dag` 表
- ADR-028 定义了 snapshot 内容寻址 → 本 ADR 把所有 parquet 统一到 `parquet/` blob store
- ADR-028 定义了 Apply/Deliver 是独立执行单位 → 本 ADR 2026-12-01 修订：不再拆 `apply_run` / `deliver_run` 独立表，而是并入 `task_run` 单表（phase=deliverable）
