# 013 记录级对比

- 状态：已接受
- 日期：2026-11-24
- 相关：ADR-009、ADR-011、ADR-012、ADR-014

## 背景

ADR-009 的校验是声明式规则，只判断行数、唯一性、合计等关系，不做记录级差异。ADR-011 定义了不可变批次与资源契约，但把主键留作将来合并使用。记录级对比被定为 v1 一等能力后，需要一个明确的数据契约与执行位置。

## 决策一：输入是统一的表引用

`TableRef` 有三种：

| 变体 | 字段 |
| --- | --- |
| `ExtractionBatch` | `connectionId`、`resource`、`extractionId` |
| `WorkspaceFile` | `path`、`sha256` |
| `QueryResult` | `queryId`、`resultRef` |

两个输入必须是表格数据；非表格输入先由运行容器规范化，v1 不直接支持。

## 决策二：主键进入资源契约

- `Resource.primaryKey` 为 `string[]`，由 `discover` 返回或连接器显式声明。
- 空数组表示 `keyless`。`keyless` 资源只支持集合 diff，界面必须标注。
- 键匹配 diff 要求两侧键列都存在且类型兼容。

## 决策三：对比语义

| 模式 | 定义 | 输出 |
| --- | --- | --- |
| 键匹配（默认） | 按 `keyColumns` 做 FULL OUTER JOIN，逐列比较 | `added` / `removed` / `changed` / `unchanged` |
| 集合（`keyless`） | 双向 `EXCEPT ALL` | `added` / `removed` |

- 键匹配时两侧主键必须唯一；重复键报 `DUPLICATE_KEY`，不静默去重。
- schema 漂移：共有列参与比较；仅一侧存在的列记入 `schemaDelta`，不当作空值；键列必须两侧都存在。
- 不做按行位置的 diff。
- 不同 `writeMode` 的批次不能直接比较，报 `WRITE_MODE_MISMATCH`。

## 决策四：增量与全量的语义

- `append`：比较两个批次的内容，即两次增量之间的差异；不构造快照，不依赖 `merge`。
- `replace`：比较两次全量快照。

## 决策五：结果与记录

- 结果不可变，写入 `.ledger/diffs/<diffId>/manifest.json` 与 `result.parquet`。
- `result.parquet` 使用 `_change_type` 列，取值 `added` / `removed` / `changed_before` / `changed_after`；`changed` 键输出两行，分别携带变更前、变更后的值；`unchanged` 只计数，不写行。
- 不写变更列清单：变化列由前后两行派生，元数据归 `manifest.json`。
- 排序按主键，再按 `_change_type` 固定顺序，保证 `logicalHash` 可复算。
- `DiffRecord` 字段：`diffId`、`left`、`right`、`mode`、`keyColumns`、`schemaDelta`、`counts`、`resultRef`、`logicalHash`、`provenance`（ADR-014）。
- 输入必须内容固定：`ExtractionBatch` 天然不可变；`WorkspaceFile` 记录 `sha256` 并在执行前校验；`QueryResult` 先物化为不可变结果文件。
- `Dataset` 不作为 diff 输入，执行前解析为具体 `extractionId` 并写入记录。
- diff 不修改输入，不产生 `Dataset`。
- 溯源图新增 `Diff` 节点，边指向两个输入。

## 决策六：执行位置

- 由查询工作进程执行（ADR-012）；键匹配用 FULL OUTER JOIN，集合 diff 用 `EXCEPT ALL`。
- 控制面不执行 diff，只记录结果与授权。

## 被否方案

| 方案 | 否决理由 |
| --- | --- |
| 位置 diff | 依赖稳定行序，源不保证顺序 |
| 快照级 diff（按主键取最新） | 与已定的“两次增量之间比较”语义不符；需要先有 merge |
| 在控制面执行 diff | 违反 ADR-012，引擎不得进入控制面 |

## 跨宿主检验

- 输入输出均为 Parquet，SQL 由查询工作进程执行，与容器引擎无关。
- 结果按 `(left, right, mode, keyColumns)` 确定；排序后 `logicalHash` 可复算。

## 影响

- `ledger-core` 新增 `TableRef`、`DiffRecord`、`DiffMode`、`DiffCounts`。
- 查询工作进程新增 diff 接口；工具面新增 `data.diff`（命名待确认）。
- 测试需要覆盖重复键、`keyless`、schema 漂移与 `writeMode` 不一致。

## 待确认

无。
