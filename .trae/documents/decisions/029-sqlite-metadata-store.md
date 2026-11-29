# 029 元数据存储：每项目一个 SQLite，parquet 文件按内容寻址统一存放

- 状态：已采纳
- 日期：2026-11-29
- 相关：ADR-028（任务单向性、数据产物与 snapshot 的区分）、ADR-014（事件/聚合/记录）、ADR-006（运行留痕）
- 依据：2026-11-29 用户拍板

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
~/.ledger/projects/<project_name>/
  ├── ledger.db              ← SQLite：所有元数据
  └── parquet/               ← 文件系统：所有 parquet blob（内容寻址）
```

- **全局根目录**：`~/.ledger/`（隐藏目录，与 `.git` / `.npm` / `.cargo` 惯例一致）
- **项目自动创建**：用户输入项目名，系统自动在 `~/.ledger/projects/<name>/` 下建目录，不手动选路径
- **去掉 `.ledger` 壳层**：项目数据直接挂在项目根下，不再多一层 `.ledger/`

### 决策二：parquet 文件按内容寻址统一存放

所有 parquet 文件（snapshot、extraction 结果、analysis 结果、dag 产物）统一存放在 `parquet/` 目录，文件名 = `<sha256前12位>.parquet`。

- **天然去重**：同一批数据只存一份（snapshot 和 dag 产物如果内容相同，共享同一个 blob）
- **垃圾回收**：定期扫描 `parquet/`，删除 `ledger.db` 里没有任何引用的孤儿 blob
- **db 只存元数据**：manifest 的内容（schema / row_count / status / timestamps）全部进 db 表，不再有 manifest.json 文件

### 决策三：过程不固化

- **queries**（本地 SQL 查询）：不落地。用户写 SQL 时实时跑，返回前 N 行给用户看。结果被认可、要喂给下一步分析时，blob 进入 `analysis_dag`。
- **diffs**（两个批次的对比）：不落地。用户点"对比"时实时算，返回前 N 行差异。结果被认可、要写回时，blob 进入 `analysis_dag`。

### 决策四：表名对称

- `analyses` → `analysis_run`（一次分析运行的过程记录）
- `apply` 从 `RunRecord` 的字段 → 独立的 `apply_run` 表（一次 Apply 执行）
- `mirror` → `analysis_dag`（DAG 定稿产物，不是凭空的"镜像"）
- `watermark` → `extraction_watermark`（明确是增量提取的水位线）

### 决策五：表名单数

表名 = 领域实体名，与 Rust struct 单数风格一一对应（`ExtractionRecord` → `extraction`），不用复数。单数不是 SQL 规定，是"表名 = 领域实体名、无翻译成本"的最标准方式。

## 表清单（9 张，全部单数）

| # | 表名 | 是什么 | 关键外键 |
|---|---|---|---|
| 1 | `connection` | 连接配置 | — |
| 2 | `extraction_watermark` | 增量提取的水位线 | `connection_id` → `connection` |
| 3 | `extraction` | 从客户库读出的批次 | `connection_id` → `connection`；`content_hash` → `parquet` |
| 4 | `analysis_run` | 一次分析运行的过程 | `result_hash` / `evidence_hash` → `parquet` |
| 5 | `analysis_dag` | DAG 定稿产物 | `blob_hash` → `parquet`；`source_analysis_run_id` → `analysis_run` |
| 6 | `apply_run` | 一次 Apply 执行（写回） | `source_dag_id` → `analysis_dag` |
| 7 | `parquet` | 统一 parquet 内容寻址索引 | —（被所有表引用） |
| 8 | `reference` | 多对多引用关系（替代目录扫描） | 多对多 |
| 9 | `task` | 任务列表 | `derived_from_task_id` → `task`（自引用） |

## 主链路血缘

```
客户库
  │
  ▼ extraction（从客户库读出）
  │
  ▼ analysis_run（分析过程）
  │
  ▼ analysis_dag（DAG 定稿产物）
  │
  ▼ apply_run（写回客户库）
  │
  ▼ 客户库
```

## 被砍掉的实体

| 实体 | 原形态 | 新定位 |
|---|---|---|
| `query` | `.ledger/queries/<id>/manifest.json` | 不落地，实时算 |
| `diff` | `.ledger/diffs/<id>/manifest.json` | 不落地，实时算 |
| `.ledger/` 壳层 | 项目目录下的 `.ledger/` 子目录 | 去掉，项目根 = 数据根 |

## 与 ADR-028 的关系

本 ADR 是 ADR-028 的存储层落地：
- ADR-028 定义了"数据产物"概念（DAG 产出物）→ 本 ADR 落地为 `analysis_dag` 表
- ADR-028 定义了 snapshot 内容寻址 → 本 ADR 把所有 parquet 统一到 `parquet/` blob store
- ADR-028 定义了 Apply 是独立 task → 本 ADR 把 `apply_run` 从 `RunRecord` 字段独立成表
