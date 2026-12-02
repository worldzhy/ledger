# 013 记录级对比

- 状态：已接受
- 日期：2026-11-24
- 相关：ADR-009、ADR-011、ADR-012、ADR-014、ADR-015

## 背景

ADR-009 的校验是声明式规则，只判断行数、唯一性、合计等关系，不做记录级差异。ADR-011 定义了不可变批次与资源契约，并把主键与 `writeMode` 纳入资源声明。记录级对比成为 v1 一等能力后，输入、身份、类型、结果与溯源都需要唯一契约；类型由 ADR-015 统一规定。

## 决策一：输入是统一的表引用

`DatasetRef` 有三种：

| 变体 | 字段 |
| --- | --- |
| `ExtractionBatch` | `connectionId`、`resource`、`extractionId` |
| `WorkspaceFile` | `path`、`sha256` |
| `QueryResult` | `queryId`、`sha256` |

- 所有输入必须是符合 ADR-015 决策一与决策二的规范 Parquet。规范 Parquet 指仅含 ADR-015 决策一的标量逻辑类型、列名精确、没有嵌套类型；CSV、XLSX 不是合法输入，先由运行容器转换为 Parquet，直接传入报 `UNSUPPORTED_FORMAT`；含嵌套类型报 `UNSUPPORTED_TYPE`。
- `WorkspaceFile` 使用工作区相对路径，必须是普通文件；规范化后不得逃出工作区，拒绝绝对路径、`..`、符号链接，拒绝 `.ledger` 与 `.git`。执行前重算 `sha256`，与记录不一致报 `INPUT_CHANGED`。
- `QueryResult` 由查询工作进程物化为 `.ledger/queries/<queryId>/result.parquet`，写一次、不可变，并记录 `sha256`；执行前校验文件存在且 `sha256` 一致，缺失或变化报 `INPUT_CHANGED`。
- `ExtractionBatch` 以 `extractionId` 引用不可变批次，天然内容固定。
- `Dataset` 不作为 diff 输入；执行前解析为具体 `extractionId` 并写入记录。
- 两个输入必须是表格数据；本决策不接受的格式不进入 diff。
- 输入在 DiffRecord 引用期间不得清理：抽取批次、查询结果与工作区文件的清理流程必须先检查 DiffRecord 引用，有引用则拒绝清理（ADR-014）。

## 决策二：键与身份

- `Resource.primaryKey` 是键的唯一权威来源，空数组表示 `keyless`。
- 每个抽取批次固化写入时的 `writeMode`、解析后的 `primaryKey` 与规范 schema（ADR-011）；diff 只读批次自身的声明，不读连接当前配置。
- 两侧都是抽取批次时，`keyColumns` 必须等于两侧批次各自固化声明的主键；两侧主键不一致报 `KEY_MISMATCH`。
- 任一侧是 `WorkspaceFile` 或 `QueryResult` 时，调用方必须显式声明键列集合；空数组表示集合比较，不是缺省值。与抽取批次混用时，声明的键必须等于该批次固化主键，不得覆盖。
- `keyColumns` 按 ADR-015 决策四规范化后存储与哈希；调用方给出的顺序不影响语义，两侧规范化后必须相等，否则报 `KEY_MISMATCH`。
- 键列不得重复，必须两侧都存在，缺失报 `MISSING_KEY_COLUMN`；类型必须严格相等，否则报 `TYPE_MISMATCH`（ADR-015）。
- 键列禁止 NULL：抽取落地与 diff 输入解析各校验一次，出现 NULL 报 `NULL_KEY`。
- 键匹配时每侧主键必须唯一，重复报 `DUPLICATE_KEY`，不静默去重；有键的 `append` 批次内部同样要求唯一，提交时拒绝。
- 比较方式由键推导，不是调用方参数：
  - 两侧都有键：键匹配。
  - 两侧都无键：集合比较。
  - 一侧有键、一侧无键：`KEY_MISMATCH`。
- `DiffRecord` 不保存比较方式字段；比较方式由 `keyColumns` 是否为空派生。

## 决策三：对比语义

| 比较方式 | 定义 | 输出 |
| --- | --- | --- |
| 键匹配 | 按 `keyColumns` 做 FULL OUTER JOIN，逐列比较 | `added` / `removed` / `changed` / `unchanged` |
| 集合 | 双向 `EXCEPT ALL`，NULL 视为相等（not-distinct） | `added` / `removed` |

- 非键列使用 `IS DISTINCT FROM` 比较，两侧 NULL 视为相同。
- `_change_type` 是结果文件的保留列名；输入任一侧包含同名列时拒绝，报 `RESERVED_COLUMN`，不做自动改名。
- schema 漂移：共有列参与比较；仅一侧存在的列记入 `schemaDelta`，不参与行分类；键列必须两侧都存在。
- `writeMode` 不一致只适用于两侧都是抽取批次；只要有一侧是 `WorkspaceFile` 或 `QueryResult`，规则不适用，不默认通过也不报错。
- 不做按行位置的 diff。

## 决策四：增量与全量的语义

- `append`：比较两个批次的内容，即两次增量之间的差异；不构造快照，不依赖 `merge`。
- `replace`：比较两次全量快照。
- `append` 资源无法比较累积 `Dataset` 的两个状态；v1 不提供 `DatasetSnapshot`，这是明确的能力边界。

## 决策五：结果与记录

- 成功 diff 写入 `.ledger/diffs/<diffId>/manifest.json` 与 `result.parquet`；失败 diff 只写 `manifest.json`。两者都不可变。
- `result.parquet` 的 schema 是两侧 schema 的并集：按列名合并，共有列与键列类型严格一致；单侧列在缺失侧填 NULL，由 `schemaDelta` 说明归属，不参与行分类。列顺序与 `schemaDelta` 的排序由 ADR-015 决策四规定。
- `_change_type` 的取值与方向固定：
  - `added`：右侧独有。
  - `removed`：左侧独有。
  - `changed_before`：左侧行。
  - `changed_after`：右侧行。
- `changed` 输出完整行；`unchanged` 只计数，不写行。
- 空结果仍然写 `result.parquet`，保留并集 schema。
- 行序：按规范化后的 `keyColumns` 顺序逐列升序；同一键按 `added`、`removed`、`changed_before`、`changed_after` 的固定顺序；集合比较按并集 schema 的全列升序，NULL 排在最后；字符串按 UTF-8 字节序。
- `logicalHash` 使用版本化头部加规范二进制行流，SHA-256，小写十六进制。schema 哈希、值编码、行帧格式与列顺序由 ADR-015 决策四统一规定；本决策只定义 diff 特有的字段与行序：
  - 头部字段顺序固定：编码版本、规范化 `keyColumns`、左侧 schema 哈希、右侧 schema 哈希、并集 schema、`schemaDelta`、计数。
  - 编码版本为大端无符号 32 位整数；其余头部字段采用 ADR-015 决策四的长度前缀与类型编码，列表按已规定的顺序写入。
  - 计数固定为四个字段：`added`、`removed`、`changed`、`unchanged`；集合比较时 `changed` 与 `unchanged` 恒为 0。
  - 行流按本决策的行序输出；每行以 `_change_type` 标记开始，随后是并集 schema 列顺序的各列值；每个值带类型标签、NULL 标记、长度与规范字节。
  - `_change_type` 在行流中以单字节枚举编码：1 为 `added`，2 为 `removed`，3 为 `changed_before`，4 为 `changed_after`。
  - 计数在头部以大端无符号 64 位整数编码。
  - 配套黄金样本测试；编码或顺序变化必须提升版本号。
- `resultHash` 是结果文件的字节哈希，用于内容寻址；语义一致性由 `logicalHash` 证明。
- `DiffRecord` 字段：`diffId`、`left`、`right`、`keyColumns`、`schemaDelta`、`counts`、`resultRef`、`resultHash`、`logicalHash`、`status`、`errorCode`、`initiatedBy`、`retryOf`、`startedAt`、`finishedAt`（ADR-014）。
- `status` 取 `succeeded` 或 `failed`。失败记录不写 `resultRef`、`resultHash`、`logicalHash`、`counts` 与 `schemaDelta`，只保留 `diffId`、两侧输入、`status`、`errorCode`、`initiatedBy`、`retryOf` 与起止时间；`keyColumns` 仅在解析成功后存在，`errorCode` 仅失败时存在。
- `counts.changed` 按键计数；`counts.unchanged` 按键计数；`added` 与 `removed` 按行计数。集合比较时 `changed` 与 `unchanged` 为 0。
- 输入必须内容固定：`ExtractionBatch` 天然不可变；`WorkspaceFile` 校验 `sha256`；`QueryResult` 物化且不可变。输入在引用期间不得清理，见决策一。
- diff 不修改输入，不产生 `Dataset`。
- 溯源图：两个输入指向 `Diff`；触发它的 `data.diff` 调用指向 `Diff`；`Diff` 指向 `result.parquet`。人工 diff 没有触发调用边，节点标注 `initiatedBy`（ADR-005）。

## 决策六：执行位置

- 由查询工作进程执行（ADR-012）；本决策不指定具体引擎。
- 控制面不执行 diff，只记录结果与授权。
- 人工 diff 只创建 `DiffRecord`，不创建 `RunRecord`；`runId` 只在确有容器运行时存在。
- 失败 diff 同样写 `DiffRecord`，`status` 为 `failed`，见决策五。

## 被否方案

| 方案 | 否决理由 |
| --- | --- |
| 位置 diff | 依赖稳定行序，源不保证顺序 |
| 快照级 diff（按主键取最新） | 与“两次增量之间比较”的语义不符；需要先有 merge |
| 在控制面执行 diff | 违反 ADR-012，引擎不得进入控制面 |
| 允许调用方覆盖资源主键 | 同一资源出现多种身份，追溯与复算失真 |
| 保留比较方式字段 | 与 `keyColumns` 重复，二者可能自相矛盾 |
| 结果只保留共有列 | 单侧列数据丢失，结果无法自证 |
| 直接哈希 Parquet 文件 | 依赖写入器、压缩与行组布局，无法跨实现复算 |

## 跨宿主检验

- 输入输出均为规范 Parquet，比较语义与容器引擎无关。
- `logicalHash` 只依赖规范字节流，不依赖引擎、区域设置或文件布局。
- 查询工作进程可整体替换，契约不变。

## 影响

- `ledger-core` 新增 `DatasetRef`、`DiffRecord`、`DiffCounts`、`SchemaDelta`；比较方式是派生方法，不进入序列化。
- 查询工作进程新增 diff 接口；工具面新增 `data.diff`。
- 错误码新增 `NULL_KEY`、`KEY_MISMATCH`、`MISSING_KEY_COLUMN`、`TYPE_MISMATCH`、`UNSUPPORTED_FORMAT`、`INPUT_CHANGED`、`WRITE_MODE_MISMATCH`、`RESERVED_COLUMN`；沿用 `DUPLICATE_KEY` 与 `UNSUPPORTED_TYPE`。
- 测试覆盖重复键、NULL 键、集合比较、schema 漂移、`writeMode` 不一致、类型不匹配、`_change_type` 保留名冲突、失败记录、输入引用检查与 `logicalHash` 黄金样本。

## 工具入口

- 工具名为 `data.diff`。
- 输入为 `left`、`right` 与可选 `keyColumns`；`WorkspaceFile` 与 `QueryResult` 输入必须显式给出键列集合，空数组表示集合比较。
