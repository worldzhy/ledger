# 037 ETL 词汇闭合：`analysis` 归入 `transform`

- 状态：已执行（2026-12-04，执行补记见文末）
- 日期：2026-12-04
- 承接：ADR-036（数据工具按来源分域，解散 `data` 域）
- 相关：ADR-016（分析结果记录与行复核语义，行为不变）、ADR-019/028（deliver 的 activity-kind 门禁）、命名注册表 §1.1/§2.1/§7/§8
- 依据：对 `analysis` 在代码中的真实职责、ETL 三段落位、生产者接线的逐项取证

## 背景

管道词汇已经收敛为 ETL 三段：

| 阶段 | 代码落点 | 产出 |
|---|---|---|
| Extract | `connection.extract` | Parquet batch + watermark（`extraction`） |
| Transform | `dataset.transform`（即时 SQL）+ task DAG 节点的实际执行 | 新 DatasetRef / Parquet |
| Load | `deliver`（ADR-019、ADR-028） | WriteMode 回写 |

`analysis` 不在这三格里的任何一格，却占着 `resource / analysis` 这个域位（注册表 §1.1）。取证结论：

1. **它不含算子，也不执行变换。** `TaskAnalysisSpec`（`crates/ledger-types/src/types.rs:378-402`）只声明 `name`、`requires_review`、`result_path`、`evidence_path`、`inputs_path`、`implementation_paths`、`params`；真正的变换由 task 的 command / DAG 节点完成。
2. **它的职责是登记与治理。** `analysis::register_from_run` 把运行产物搬进 `.ledger/analyses/<id>/`、计算 `semantic_hash`、按 `requires_review` 生成 `reviews.jsonl` 与 `_review_status`。即：产出契约 + 溯源 + 复核门，三样都是 Transform 阶段的治理属性。
3. **它从未被真实流程检验。** `register_from_run` 在 production 代码中零调用者（全仓仅 `analysis/mod.rs` 的 re-export 与 26 处测试）。读/复核接口已接线（`list_analyses` / `preview_analysis` / `review_analysis_rows`），写入端未接。
4. **规模**：`analysis` 相关标识符 366 处（production，不含测试）、4 个 IPC 命令、存储路径 `.ledger/analyses/`、前端 13 个文件、task 契约字段 `TaskAnalysisSpec`。

诊断：功能设计成立（声明式、版本化、可复核的产出是 Transform 的真实需要），**错在命名与分层**——以人的意图（"分析"）命名管道机制，并把一个 Transform 变体提升为与 E/T/L 平行的独立资源。这与 ADR-036 诊断 `data` 的病因同源：词义与位置无关，于是什么都往里塞。

## 决策一：ETL 三段是唯一管道词汇，不接受第四个并列域

资源域必须能落到 E / T / L 之一（或对象域、执行域，见 ADR-036 决策一）。`analysis` 不满足，故 `resource / analysis` 这一域位取消。

## 决策二：`analysis` 归入 `transform`，以 kind 区分即时与声明式

```
TransformRecord {
    kind: AdHoc | Declared,   // AdHoc = 现 dataset.transform；Declared = 现 analysis
    ...
}
```

- `AdHoc`：同步 SQL（`workspace::query`），产出 `QueryRecord` + 内容寻址 Parquet。
- `Declared`：任务声明、版本化（`script_hash` / `param_hash` / `semantic_hash`）、由 DAG 运行触发，产出 mapped `result.parquet` + `evidence.parquet`。
- 存储：`.ledger/analyses/` → `.ledger/transforms/`。
- 契约：`TaskAnalysisSpec` → `TaskTransformSpec`；`AnalysisRecord` / `AnalysisInput` / `AnalysisFlowRef` / `AnalysisStatus` 等随之改名为 `Transform*`。

> 合并形态（单记录双 kind，还是 AdHoc / Declared 两张表）留待接线后按真实产出形状定，不在本 ADR 预设。

## 决策三：`review` 是 Declared 变换的状态，不是独立概念

`ReviewEntry` / `ReviewStatus` / `reviews.jsonl` / `_review_status` 保留其行为（ADR-016 决策不变），但归属从"独立资源的视图"降为"Declared 变换的复核门状态"。前端 `review` 面板因此不再是与 `dataset.*` 并列的域内概念，而是 `transform` 的复核视图。

## 决策四：执行顺序为先接线、后合并

`Declared` 变换当前无生产者，合并语义无法验证（未知：单条记录能否同时承载 AdHoc 的同步返回与 Declared 的 DAG 异步登记；复核门是否需要在 AdHoc 上也可选）。因此**不在接线前做改名或合并**。

执行门禁：

1. 先把 `register_from_run` 接到 DAG 执行路径，使 `Declared` 变换在生产中真实产生记录。
2. 接线后跑通一条完整 E→T（Declared）→review→L 流程，确定记录形状。
3. 再按决策二/三执行合并与改名，分提交：① `TransformRecord.kind` 引入 ② 类型改名 ③ IPC 改名（`analysis_*` → `transform_*`）④ 存储路径迁移（含未上线不做兼容层）⑤ 前端与 registry 同步。
4. 每批跑 `cargo check --workspace && cargo test --workspace && cargo fmt`、`npm run check && npm run types:check && npm run fmt:check && npm run test`。
5. 不 push，等用户明确指令。

## 被否方案

| 方案 | 否决理由 |
|---|---|
| 保留 `resource / analysis` 作为独立域 | 与 ETL 词汇不闭合；词义与管道位置无关，会重复 `data` 的病因（泛词吸一切） |
| 立即改名不接线 | 给一个没有生产者的结构改名，改完仍是空壳；合并形态也无法验证 |
| 把 `analysis` 定位成 ETL 之外的探索层 | 代码事实不支持：它由 task DAG 声明执行、产出契约化、带人工复核门，是管道内治理，不是自由探索 |
| 只把 `Analysis*` 改名成 `Transform*`，不引入 kind | 会把即时 SQL 与声明式可复核变换压成同一个词，重现 ADR-036 修掉的"一义两词/一词两义"问题 |

## 影响面

| 面 | 现状 | 目标 |
|---|---|---|
| 资源域 | `resource / analysis` | `resource / transform`（`kind: Declared`） |
| 类型 | `AnalysisRecord`、`AnalysisAttempt`、`AnalysisFlowRef`、`AnalysisInput`、`AnalysisStatus`、`ReviewEntry`、`ReviewCounts`、`TaskAnalysisSpec` | `TransformRecord` 等（`Review*` 名义保留，归属改变） |
| IPC | `list_analyses`、`preview_analysis`、`review_analysis_rows`、`list_review_entries` | `transform_*`（注册表 §2.1 目标名待本 ADR 执行时重定） |
| 存储 | `.ledger/analyses/<id>/{result.parquet,evidence.parquet,reviews.jsonl}` | `.ledger/transforms/<id>/...` |
| 前端 | `src/features/dataset/review-panel.tsx`（由 inspector 渲染）、`dataset.review` i18n key | `transform` 复核视图；key 归属随域合并重定 |
| 注册表 | §1.1 `resource / analysis` 行、§2.1 四行、§7 存储行 | 由 NRM-13 承载 |

## 执行补记（2026-12-04）

决策一至三按原文执行；决策四的门禁已关闭，决策二留下的开放问题在接线后按真实产出形状落定。本节只记录执行事实与偏差，不改写正文。

### 门禁关闭情况

1. **Declared 生产者已接通**：`894e1d6` 让 DAG executor 在节点成功/失败后调用 `register_transform`，记录带 `node_id` 与 `parent_run_id`；`.ledger/transforms/<id>/{result.parquet,evidence.parquet}` 成为真实产物路径。
2. **E→T(Declared)→review→L 已跑通**：`workspace::workbench` 的端到端用例覆盖 transform 登记 → 复核行写入 `_review_status` → deliver 读取；`5259858` 补上"被下游以 `TransformResult` 表引用的记录不被保留策略删除"。
3. 后续提交按门禁顺序落地，纯改名与行为变化分开。

### 决策二的开放问题：单表 `transform_run` + `kind`

原 ADR 把"单记录双 kind 还是两张表"留给接线后判断。结论是**一张表**，理由取自两 kind 的实际产出形状：

| 观察 | AdHoc | Declared |
|---|---|---|
| 产物位置 | `.ledger/transforms/<id>/result.parquet` | 同左 |
| 解析契约 | `semantic_hash` + `result_hash` | 同左 |
| 复核门 | 无（固定 `requires_review=false`） | 可选 |
| 差异列 | `max_rows` 有值 | `node_id` / `parent_run_id` 有值 |

两 kind 的解析路径与产物契约完全一致，差异只是几个可空列；两张表会把"如何解析一个变换产物"复制成两套代码。`kind` 因此是记录字段而不是表。

### 执行偏差

1. **`QueryRecord` 家族整体删除**（决策二原文只要求"保留现 `dataset.transform`"）。`query_run` 与 `transform_run` 的列几乎同构（`sql` 即 `implementation`），留两套记录等于把 `AdHoc` 和 `Declared` 又拆成两个域。即时 SQL 现在登记为 `TransformRecord{kind: AdHoc, implementation: sql, max_rows, inputs[alias]}`，`query_run` 表删除。
2. **`TransformInput` 收敛为结构体** `{ table: DatasetRef, alias?: String }`。原 `TransformResult` 变体与 `DatasetRef::TransformResult` 表达同一事实（ADR-038 已把变换产物定为一等 DatasetRef），保留双表示会让 `validate`/`retention`/`resolve` 各写两套分支。`DatasetRef::QueryResult` 随之删除。
3. **`task_run` 的探索期变换列已删除**。`flow_name` / `script_hash` / `requires_review` / `result_ref` / `result_hash` / `schema` / `row_count` / `semantic_hash` / `evidence_ref` / `evidence_hash` / `review_counts` 在 `task_run` 中已无 writer（`TaskRunDto` 也从未暴露它们），保留只会让表继续声称一个不存在的职责。删除后 `SCHEMA_VERSION=7`，`TaskRunRow` 只剩运行审计与交付列，`update_task_run_review` 一并删除。
4. **复核仍是 Declared 专属**：`requires_review` 在 AdHoc 上恒为 false，所以复核面板不需要按 `kind` 分组——AdHoc 记录不会出现。前端只把 AdHoc 的 trace 节点标签改为 SQL 首行（记录 `name` 对 AdHoc 固定为 `adhoc`）。
5. **`TaskAnalysisSpec` 不再改名成 `TaskTransformSpec`**：它在本 ADR 执行前已退化为 `task.provenance`（任务血缘声明），没有独立的变换声明类型可改名。

### 验证

- `cargo check --workspace --all-targets`、`cargo test --workspace`（53 个测试套件全绿）、`cargo fmt --all -- --check`。
- `npm run check`（`tsc --noEmit`）、`npm run fmt:check`、`npm run test`（11 个 vitest 用例）、`npm run types:check`。
- 提交：`894e1d6`（接线）→ `5259858`（保留引用）→ `81106d4`（词汇改名）→ `765ad10`（合并为 `transform_run`）→ `63e6760`（删 `DatasetRef::QueryResult`、收敛 `TransformInput`）→ `7a66d94`（前端文案）。未 push。

### 未做

- IPC 命令名仍是 `list_transforms` / `preview_transform` / `review_transform_rows` / `list_review_entries`；按注册表 §2.1 的命名轴目标是 `transform_list` / `transform_preview` / `transform_review_rows` / `transform_list_review_entries`，属批次 B 剩余的纯改名项，本次不动，避免与行为提交混在一起。
