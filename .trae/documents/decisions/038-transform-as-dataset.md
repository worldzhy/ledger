# 038 变换产物是一等数据集：单条 `transform_run` + Load 复核门

- 状态：已接受（执行分两段：先接线，后改名合并）
- 日期：2026-12-04
- 承接：ADR-037（`analysis` 归入 `transform`，先接线后合并）
- 相关：ADR-016（结果族与人工复核，行为语义不变）、ADR-019/028（deliver）、ADR-029（ledger.db 为真源）、ADR-032（内容寻址 Parquet）、ADR-033（变换沙箱）
- 依据：对 E→T→L 全链路逐段取证（见「取证」），确认断点不在算子而在**产物地址**与**声明落点**

## 背景与取证

链路三段的现状：

| 段 | 生产者 | 产物地址 | 是否可被下游寻址 |
|---|---|---|---|
| E | `connection.extract` → `workbench::extract_for_task_run` | `extraction` 行 + `.ledger/parquet/<hash>.parquet` | 是（`DatasetRef::ExtractionBatch`） |
| T（AdHoc） | `dataset.transform` → `workspace::query` | `query_run` 行 + `.ledger/parquet/<hash>.parquet` | 是（`DatasetRef::QueryResult`） |
| T（Declared） | 无生产者（`register_from_run` 零调用） | `.ledger/analyses/<id>/result.parquet` 副本 | 否 |
| T（DAG 节点） | `executor::execute_transform` | `project_dir/tmp/dag/<run>/<node>/output.parquet` | 否（仅 `dag_state` 记路径） |
| L | `executor::execute_load` | 目标连接 | — |

断点：

1. **`DatasetRef` 没有变换产物变体**，`resolve_dataset_ref` 只认 ExtractionBatch / ProjectFile / QueryResult / Backup。DAG 节点的输出既无内容哈希、也不进 `parquet` 索引、也不落 DB，只以工程相对路径塞进 `dag_state.node_outputs`；`persist_dag_state` 只在 stepwise/preview 写，full 跑完后该产物事实上不可寻址。
2. **声明式变换是死分支**：无生产者（`TaskAnalysisSpec` 没有任何写入点，`task.analysis_spec` 列实际存的是 `{sessionId,template}` / `{kind:"restore"}` 这类来源 JSON），也无消费者（其结果不是 `DatasetRef`）。
3. **复核门不在链上**：`requires_review` 只影响生成 `reviews.jsonl`，Load 不检查 `_review_status`，未复核的行照样写回。
4. **证据无生产者**：`prepare_reviewable` 硬性要求 `evidence.parquet`，而没有任何执行路径产出它。
5. **产物双轨**：AdHoc 走内容寻址 `parquet/<hash>.parquet`，Declared 走 `.ledger/analyses/<id>/` 副本，DAG 节点走 `tmp/dag/`；同一类 Parquet 三套地址、三套 tmp 语义（`.ledger/tmp` 与 `project_dir/tmp` 并存）。
6. **两套声明**：`TaskAnalysisSpec`（文件约定：result_path/evidence_path/inputs_path/implementation_paths/params）与 DAG 节点（input/transform/output）描述同一件事，且前者无人使用。

诊断：算子、沙箱、写回门禁都是成立的；**缺的是「变换产物的身份」与「声明的唯一落点」**。产物不是数据集，链路就在 T 处断掉；声明有两套，第二套就必然腐烂。

## 决策一：变换产物是一等数据集

```rust
DatasetRef::TransformResult { transform_id: String, semantic_hash: String }
```

- 取代 `DatasetRef::QueryResult`。
- 解析：`transform_run` 行必须 `status = succeeded`、`semantic_hash` 与引用一致、`result_ref` 指向的文件哈希等于行内 `result_hash`。
- `semantic_hash` 是**语义身份**（实现源码 + 输入的数据集身份），跨重跑稳定，且不受复核影响（复核只改 `_review_status` 列）。
- 由此 E→T→T→L 的节点间只传 `DatasetRef`，不传路径。

## 决策二：单条 `transform_run` 记录，`kind` 区分即时与声明式

```rust
TransformRecord {
    transform_id, kind: AdHoc | Declared, name: Option<String>,  // Declared = DAG 节点 id
    source: String,                     // SQL 或脚本原文
    inputs: Vec<TransformInput>,        // { alias, dataset: DatasetRef }
    requires_review: bool,
    status, schema, row_count, bytes,
    result_ref, result_hash, evidence_ref, evidence_hash,
    semantic_hash, script_hash, review_counts,
    task_run_id: Option<String>, node_id: Option<String>,
    error_code, initiated_by, retry_of, started_at, finished_at,
}
```

- 表：`transform_run` 取代 `query_run`；不再用 `phase='exploring'` 的 `task_run` 行承载结果。
- 存储：两者都进内容寻址 `parquet/<hash>.parquet`；审计日志 `reviews.jsonl` 落在 `.ledger/transforms/<id>/reviews.jsonl`。复核改状态列会产生新的 result 哈希并把行指向新 blob（不可变 blob + 可变指针），旧 blob 留给保留策略回收。
- 合并按 ADR-037 顺序：**先接线（本 ADR 第一段），跑通 E→T(Declared)→review→L 后再执行表合并与改名**。

## 决策三：DAG 节点就是声明式变换的声明

- `TransformNodeConfig` 增加 `requires_review: bool`（默认 false），其余声明即现有 `input` / `transform` / `output`。
- 删除 `TaskAnalysisSpec`、`TaskParameter`、`inputs_path` 清单、`params`、`params_from_spec`、`validate_spec`、`register_from_run`：文件约定那套是第二套声明，与 DAG 重复且无生产者。
- `task.analysis_spec` 列改名为来源列（内容本就不是 spec），在改名批次执行。

## 决策四：复核门放在 Load 入口

- Declared 且 `requires_review` 的变换，其产物在进入 Load 前必须复核完毕：`pending` / `deferred` 一律阻断本次执行并返回「N 行待复核」。
- 通过后交付**生效子集**：只取 `_review_status = accepted` 的行，且从交付数据中去掉保留列 `_row_id` / `_review_status`。
- 生效子集物化为确定性文件 `.ledger/tmp/reviewed/<transform_id>-<hash前缀>.parquet`，preview 与 execute 走同一函数，保证第二道门的行影响可比。
- 复核发生在 preview 之后、approve 之前：preview 因「待复核」把一个或多个 Load sink 标为失败并给出原因；复核完成后重试 preview（复用 `dag_state`，不再重跑生产者）→ 测量生效子集 → 审批 → 执行。

## 决策五：证据由变换自己产出

- 容器契约增加 `/work/evidence.parquet`，宿主以 `LEDGER_EVIDENCE_PATH` 传给 Python 变换；SQL 变换天然写不出逐行证据。
- `requires_review = true` 而证据缺失 → 登记为 `Failed`（ADR-016 决策六「没有证据不得复核」），fail-closed。
- 需要复核的 SQL 变换因此必须改写为 Python，或者声明 `requires_review = false`。

## 被否方案

| 方案 | 否决理由 |
|---|---|
| 只接 `register_from_run`，保留文件约定 spec | 声明有两套，DAG 是执行真相而 spec 是死真相；接线后两者仍会漂移 |
| 保留 `tmp/dag/<run>/<node>/output.parquet` 作为产物地址 | 无哈希、无索引、不进 DB，跨运行不可寻址，且与 `.ledger/tmp` 的 tmp 语义冲突 |
| 复核只做标记、不阻断交付 | 违背 ADR-016 决策三「需复核的结果行复核后才生效」 |
| 交付全部行、复核仅审计 | 被人工拒绝的行会写进生产表，复核失去意义 |
| 宿主为 SQL 变换伪造证据行 | 伪造「该行的判定依据」，违背 ADR-016 决策六的实质 |

## 执行顺序

第一段：接线（`analysis` 名称暂留，避免与合并混在一起）

1. `ledger-types`：加 `DatasetRef::TransformResult`；加 `TransformNodeConfig.requires_review`；删 `TaskAnalysisSpec` / `TaskParameter`。
2. `ledger-parquet-catalog`：`resolve_dataset_ref` 新增分支（读记录 → 校验 semantic/result 哈希）；`listing` 与引用检查补分支。
3. `ledger-workspace::analysis`：新增 `register_transform`（入参为产物文件/证据文件路径、实现源码、输入引用、节点与 run 信息）；删除 spec 驱动路径；测试改为直接传文件。
4. `ledger-workspace::executor`：`NodeRuntime` 携带 `DatasetRef`；Transform 节点成功后登记；`dag_state.node_outputs` 存数据集引用；Load 入口复核门 + 生效子集。
5. `ledger-workspace::dag`：`validate_delivery_dataset` 接受 `TransformResult`。
6. 集成测试：mock 连接器 + mock runner 跑通 E→T(Declared, requires_review)→review→gate→L。

第二段：改名与合并（ADR-037 的五个批次，独立提交）

7. ① 引入 `TransformRecord.kind` 与 `transform_run` 表 ② 类型改名 ③ IPC 改名 ④ 存储路径迁移 ⑤ 前端与注册表。

每批验证：`cargo check --workspace && cargo test --workspace && cargo fmt`、`npm run check && npm run types:check && npm run fmt:check && npm run test`；不 push。
