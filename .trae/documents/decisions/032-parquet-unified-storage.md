# 032 Parquet unified storage 落地：磁盘路径统一 + backup 表新增

- 状态：已实施（2026-12-01）
- 日期：2026-11-30
- **修订（2026-12-01）**：本文 L13 "analysis_run.result_hash → parquet" 中的 `analysis_run` 已随 ADR-029 合并入 `task_run`（phase=exploring）；backup 表 FK 字段 `deliver_run_id` 已订正为 `task_run_id`（L70）。
- 相关：ADR-029（元数据存储：SQLite + parquet 内容寻址）、ADR-019（写回两道闸门）、ADR-031（DeliverContext 分层）
- 依据：2026-11-30 用户拍板

## 背景

ADR-029 已定稿两条原则：

1. **parquet 文件按内容寻址统一存放**（决策二）：所有 parquet 文件（snapshot、extraction 结果、analysis 结果、query 结果、diff 结果）统一存放在 `parquet/` 目录，文件名 = `<sha256前12位>.parquet`。
2. **`parquet` 表**（表清单 #7）：统一 parquet 内容寻址索引，被所有表引用（`extraction.content_hash` → `parquet`、`task_run.result_hash` → `parquet` 等——2026-12-01 修订：原 `analysis_run` 已并入 `task_run`）。

但当前代码有两个执行缺口：

### 缺口一：磁盘路径未落地

[ledger-parquet-catalog/src/paths.rs] 仍按类型分目录：

```
.ledger/
  extractions/<conn>/<resource>/<extraction_id>/
  diffs/<diff_id>/
  queries/<query_id>/
  snapshots/<sha256>.parquet          ← 唯一内容寻址的
```

与 ADR-029 决策二"统一存放"不一致——只有 snapshots 是内容寻址，extraction / diff / query 仍按类型分目录。

### 缺口二：backup 表缺失

ADR-029 表清单 11 张表中没有 backup 表。当前 backup 元数据只是 `DeliverRecord.backup_path: Option<String>` 字段（[ledger-types/src/data/types/deliver.rs:126]）——一个路径字符串，没有独立表记录"哪个 hash、对应哪个 deliver run、目标表是什么"。

## 决策

### 决策一：磁盘路径统一到 `parquet/` blob store

所有 parquet 文件统一存放在 `parquet/` 目录，文件名 = `<sha256前12位>.parquet`。不再按类型分目录。

```
.ledger/
  parquet/                    ← 统一内容寻址目录
    <hash1>.parquet           extraction 产物
    <hash2>.parquet           diff 结果
    <hash3>.parquet           query 结果
    <hash4>.parquet           analysis 输出
    <hash5>.parquet           backup 镜像
```

- **天然去重**：同一批数据只存一份（extraction 产物和 backup 镜像如果内容相同，共享同一个 blob）
- **垃圾回收**：定期扫描 `parquet/`，删除 `ledger.db` 里没有任何引用的孤儿 blob
- **paths.rs 简化**：不再需要 `extractions_root` / `diffs_root` / `queries_root` / `snapshots_root`——统一为 `parquet_root` + `parquet_file(hash)`

### 决策二：backup 表新增

backup 不存文件，引用 `parquet` 表。

```sql
CREATE TABLE backup (
    id TEXT PRIMARY KEY,
    file_hash TEXT NOT NULL REFERENCES parquet(hash),
    rows_hash TEXT,
    task_run_id TEXT REFERENCES task_run(id),
    target_table TEXT NOT NULL,
    started_at TEXT NOT NULL,
    finished_at TEXT NOT NULL
);
```

- `file_hash`：引用统一 parquet 表——backup 文件本身不独立存储，就是 `parquet` 表里的一个 blob。与 extraction 双哈希对齐（2026-12-01 修订：原名单列 `parquet_hash`，现对齐为 `file_hash` + `rows_hash`）
- `rows_hash`：逻辑行哈希（schema + primary_key + rows），dedup 用，无 FK。与 extraction 同语义
- `task_run_id`：关联的 task_run（backup 是在这个 run 触及客户库时拍的）。注：原设计 `deliver_run_id` 已随「analysis_run + deliver_run 合并为 task_run」（2026-12-01 定稿）改为 `task_run_id`；可空——dry-run 阶段未落 task_run 前为 NULL
- `target_table`：备份的目标表（restore 时要知道写回哪）
- `started_at` / `finished_at`：备份窗口的真实起止时刻。窗口钉在 dry-run 读目标表（可达 1G）并流式写入 content-addressed blob 的整段——`started_at` = 发起 `send()` 前，`finished_at` = `send()` 返回后。原设计单列 `created_at` 是"登记时刻"，不能反映大表备份耗时，2026-12-01 修订为双时间字段

**dry-run 概念泛化**（2026-12-01 定稿）：dry-run 不再专属于 deliver。exploring 期 task_run 的假跑、deliverable 期的写回前预览，都是「假跑预览」。backup 由「每次触及客户库的 task_run」拍摄，不限于 deliverable 期。

### 决策三：DeliverRecord 字段适配

`DeliverRecord.backup_path: Option<String>` → `DeliverRecord.backup_id: Option<String>`（引用 `backup` 表主键），不再存路径字符串。

## 命名对照

| 旧 | 新 | 说明 |
|----|----|------|
| `.ledger/snapshots/<hash>.parquet` | `.ledger/parquet/<hash>.parquet` | 统一目录 |
| `.ledger/extractions/.../` | `.ledger/parquet/<hash>.parquet` | 统一内容寻址 |
| `.ledger/diffs/<id>/` | `.ledger/parquet/<hash>.parquet` | 同上 |
| `.ledger/queries/<id>/` | `.ledger/parquet/<hash>.parquet` | 同上 |
| `before_image_path: Option<String>`（DeliverPreview 字段） | `backup_id: Option<String>` | 引用 backup 表 |
| `snapshot_dir: Option<String>`（wire 协议字段） | `should_backup: bool`（ADR-031 已定） | 目录路径由后端约定 |

## 影响

- `ledger-parquet-catalog/src/paths.rs`：删除 `extractions_root` / `diffs_root` / `queries_root` / `snapshots_root`，统一为 `parquet_root` + `parquet_file(hash)`。
- `ledger-db/src/migrations/`：新增 migration 创建 `backup` 表。
- `ledger-types/src/data/types/deliver.rs`：`DeliverPreview.before_image_path` → `backup_id`；`DeliverRecord.backup_path` → `backup_id`。
- `ledger-connector-runtime/src/connectors/`：postgres / sqlite mutate.rs 的 snapshot 写入路径改为写 `parquet/` 统一目录。
- `ledger-workspace/src/deliver.rs`：备份文件路径解析改为查 `parquet` 表。

## 与 ADR-029 / ADR-031 的关系

- 本 ADR 是 ADR-029 已定稿原则的**执行落地**——不是新决策，是把"parquet 统一内容寻址"从纸面落到磁盘路径与表结构。
- ADR-031 只管 data plane 类型组织（`DeliverContext` + `DryRunOptions`）；本 ADR 管存储层（磁盘路径 + backup 表）。两者独立实施。
