# 036 域判据修订：数据工具按来源分域，解散 `data` 域

- 状态：已接受
- 日期：2026-12-03
- 修订：ADR-035（决策一域判据、决策二域闭集、决策三逐工具落点）
- 相关：ADR-007（审批语义，正交不变）、ADR-032（统一 Parquet 存储）、命名注册表 §1/§3/§8
- 依据：ADR-035 落地后对 `data` 域语义、`query` 动词歧义、extract/query 下游关系的逐项复核取证

## 背景

ADR-035 以"工具写入的聚合的业务域"为单一判据，把 `db.query → connection.query`、`data.query`（新增）、`data.extract`、`data.diff` 落位。落地后复核暴露三个问题：

1. **`data` 域太泛**。`data` 不表达"本地"、不表达"物化"、不表达"数据集"——它和 `connection.query` 的外部结果、`http.fetch` 的响应体、`model.infer` 的输出都是"数据"。域闭集中其余 7 个（project / connection / task / skill / model / compute / http）都是具体对象或通道，唯独 `data` 是泛指。
2. **`query` 动词语义冲突**。`connection.query` 是**预览探针**（外部 SQL、写会话 CSV、无 Record、无下游、parquet 即写即删），`data.query` 是**物化变换**（本地 DatasetRef SQL、写 QueryRecord + 内容寻址 Parquet、可被下游引用）。两者都叫 query 却行为相反。
3. **extract 与 connection.query 被域判据拆开，但直觉上同源**。二者都读取外部 connection，却因"是否写聚合"分属 data / connection 两域。复核确认域前缀只是命名字符串，无运行时语义——`DatasetRef` 解析、policy、audit 都不按域前缀分支（`resolve.rs` 按记录类型解析，不看工具名前缀）。所以"写入侧判据会让 extract→transform→diff 流水线断裂"是个假命题，组合靠 `DatasetRef` 句柄，不靠域前缀。

## 决策一：域判据改为"数据工具按来源分域"，三原则并存

ADR-035 声称的"单一写入侧判据"对 `connection` 和 `http` 已不成立（二者不写持久聚合，是硬塞的"接入族例外"）。本 ADR 承认域闭集本就是**三原则并存**，不再假装有单一判据：

| 原则 | 域 | 含义 |
|---|---|---|
| **数据来源** | `connection` / `dataset` / `http` | 工具读取的数据源在哪里 |
| **对象类型** | `project` / `task` / `skill` / `model` | 工具操作的主体聚合 |
| **执行环境** | `compute` | 工具运行的容器化执行通道 |

对数据面工具（connection / dataset / http），**域 = 数据来源**：

- 读取**外部连接** → `connection` 域（preview / extract / discover / call）
- 读取**本地已物化数据集**（DatasetRef）→ `dataset` 域（transform / diff）
- 读取**任意 HTTP URL** → `http` 域（唯一接入族例外，无聚合无记录）

对象域与执行域维持 ADR-035 落点不变。

## 决策二：解散 `data` 域，改名 `dataset`

`data` 域剩余成员（extract 迁出后只剩 query / diff）全部操作本地 `DatasetRef`，故域改名 `dataset`。改名后 `data` 作为工具面域前缀**彻底消失**。

> IPC 命令 `data_extract` / `data_query` / `data_diff` 不在本 ADR 范围（IPC 面是独立 surface，见注册表 §2 复核，未上线前允许与工具面暂时不一致）。本 ADR 只改模型工具面。

## 决策三：逐工具改名（纯改名，行为/结构不变）

| 现名 | 目标名 | 依据 |
|---|---|---|
| `data.extract` | **`connection.extract`** | 读取外部 connection，按来源归 connection 域；产物仍为 ExtractionRecord + DatasetRef，下游组合不受影响（组合靠 DatasetRef） |
| `connection.query` | **`connection.preview`** | 它是预览探针（无 Record、无下游、CSV 会话产物），不是 query；`query` 动词让与无歧义场景 |
| `data.query` | **`dataset.transform`** | 它把本地 DatasetRef 加工成新的 DatasetRef 并物化，是变换；动词从 ADR-035 小集外新增 `transform` |
| `data.diff` | **`dataset.diff`** | 仅域改名 data→dataset |

**动词小集变更**：新增 `transform`、`preview`；`query` 从工具面退役（IPC `data_query` 保留，工具面不再使用）。ADR-035 的 `inspect` 仍未启用（task 状态走上下文注入，不加工具）。

## 决策四：preview / materialize 轴显式化

改名后工具面形成清晰的 2×2（来源 × 是否物化）：

| | 外部源 | 本地源 |
|---|---|---|
| **preview（不留 Record）** | `connection.preview` | `dataset.preview`（缺失，触碰 ADR-008 数据出口，待单独裁决） |
| **materialize（产 DatasetRef）** | `connection.extract` | `dataset.transform` |

`dataset.diff` 产 DiffRecord（对比记录，不是 DatasetRef），属 materialize 侧的对比变体。此轴由动词表达，不再隐藏在 `query` 的歧义里。

## 被否方案

| 方案 | 否决理由 |
|---|---|
| 维持 ADR-035 写入侧判据 | 对 connection/http 已是例外；且把同源的 extract 与 preview 拆到两域，模型查找割裂 |
| `data.query` 保留 query 之名 | 与 `connection.query`（预览）行为相反，同名误导；流水线节点应叫 transform |
| 合并 extract 与 query 为一个工具 | 二者输入（外部 vs 本地）、副作用（watermark/retry vs 无）、审批类别（InboundRead vs LocalRead）本质不同，合并会吞掉增量抽取状态机 |
| query 结果不存 Parquet | 会断 DatasetRef 下游组合（query 结果可被 transform/diff/analysis 引用）；正确方向是区分保留策略（存档 vs 派生缓存），不在本 ADR 范围 |

## 与 ADR-035 / ADR-007 的关系

- **取代 ADR-035** 的决策一（判据）、决策二（闭集）、决策三（落点）。ADR-035 的决策四（NRM 裁决关系）与执行门禁为当时记录，保留。
- ADR-035 正文不可变，仅加 header pointer 指向本 ADR。
- **不改变 ADR-007 审批语义**：域判据决定前缀，审批边界（PreparedCall.category / permanent_allowed / impact / reversible）正交不变。`connection.preview` 仍为 InboundRead，`dataset.transform` 仍为 LocalRead。

## 执行门禁

1. 本 ADR + registry 同步为**架构文档提交**，先于改名。
2. 纯改名**单独提交**：canonical 名、`PreparedCall.tool`、schema name、system prompt 中英文、policy/audit 测试、i18n labels、wire 测试列表、前端 conversation 记录判断；`POLICY_VERSION` 5→6。不得夹带行为变化。
3. IPC 面（`data_extract` / `data_query` / `data_diff`）不在本批次，留待注册表 §2 复核裁决。
4. 验证：`cargo check --workspace && cargo test --workspace && cargo fmt`，前端 `tsc --noEmit` 确认生成物一致。
5. 不 push，等用户明确指令。

---

## 补记（2026-12-03）：注册表 §2 复核裁决

本补记只增补决策二留下的悬置项（IPC 面是否跟随来源判据），不改动上文任何正文。

### 取证

11 个 `data_*` IPC 命令全部可按来源归类，无跨类残留：

| 现名 | 参数 → 返回 | 来源侧 | 对应工具 |
|---|---|---|---|
| `data_catalog` | `connectionId` → `Catalog?` | 外部 connection（读 `.ledger/connections/<id>/catalog.json`） | — |
| `data_discover` | `connectionId` → `Catalog` | 外部 connection | `connection.discover` |
| `data_extract` | `connectionId,resource` → `ExtractionBatchSummary` | 外部 connection | `connection.extract` |
| `data_batches` | `connectionId,resource` → `ExtractionBatchSummary[]` | 外部 connection | — |
| `data_delete_batch` | `connectionId,resource,extractionId` → `ExtractionBatchSummary[]` | 外部 connection | — |
| `data_query` | `sql,inputs,maxRows` → `QueryAttempt` | 本地 DatasetRef | `dataset.transform` |
| `data_diff` | `left,right,keyColumns` → `DiffAttempt` | 本地 DatasetRef | `dataset.diff` |
| `data_diffs` | `()` → `DiffRecord[]` | 本地 DatasetRef | — |
| `data_preview` | `table: DatasetRef` → `ArtifactPreview` | 本地 DatasetRef | — |
| `data_preview_diff` | `diffId` → `ArtifactPreview` | 本地 DatasetRef | — |
| `data_delete_diff` | `diffId` → `DiffRecord[]` | 本地 DatasetRef | — |

无运行时前缀依赖（`resolve.rs` 按记录类型解析，policy/audit 不看工具名或命令名前缀）；前端 14 处调用点 / 8 个文件；Rust 侧 11 个 handler + `lib.rs` 注册表 + `bindings.rs` 生成清单 + 2 处契约测试字符串。故 IPC 拆分为纯改名。

### 补记决策一：IPC 跟随来源判据，`data_*` 拆分为 `connection_*` / `dataset_*`

| 现名 | 目标名 |
|---|---|
| `data_catalog` | `connection_get_catalog` |
| `data_discover` | `connection_discover` |
| `data_extract` | `connection_extract` |
| `data_batches` | `connection_list_batches` |
| `data_delete_batch` | `connection_delete_batch` |
| `data_query` | `dataset_transform` |
| `data_diff` | `dataset_diff` |
| `data_diffs` | `dataset_list_diffs` |
| `data_preview` | `dataset_preview` |
| `data_preview_diff` | `dataset_preview_diff` |
| `data_delete_diff` | `dataset_delete_diff` |

`data` 作为 IPC 资源 namespace 同时退场：注册表 §1.1 原 `resource / data` 四行按来源拆为 `resource / connection`（Extraction/Watermark、Catalog 与逻辑数据契约）与 `resource / dataset`（`DatasetRef` 与 Query 记录、Diff 结果）。

**接受 4 对跨面同名**：`connection_discover`、`connection_extract`、`dataset_transform`、`dataset_diff` 在 IPC 命令与工具 wire 上是同一字符串。依据注册表 §0.1「同一名字在不同 surface 是不同注册项」——同一操作跨面同词是目标而非冲突；区分靠 surface 与结构化字段，不靠名称后缀。

### 补记决策二：`data_query → dataset_transform`，不采用 `dataset_query`

IPC `data_query` 与工具 `dataset.transform` 调用同一 `workspace::query` 实现（入参同为 `sql,inputs,maxRows`，同样写 `QueryRecord` + 内容寻址 Parquet）。IPC 面若保留 `query` 谓词，会重新制造正文背景第 2 条的并置歧义：`dataset_preview` 返回 `ArtifactPreview`、不落记录，`dataset_query` 落 `QueryRecord`，二者同域并置正是 `connection.query` 被改名的原因。`query` 动词在 IPC 面同样退役。

### 补记决策三：名称不变式下沉到实现类型与目录

工具实现类型名与 canonical 名对齐（纯改名，行为不变）：

| 现类型名 | 目标类型名 | 实现工具 |
|---|---|---|
| `DataDiscoverTool` | `ConnectionDiscoverTool` | `connection.discover` |
| `DataExtractTool` | `ConnectionExtractTool` | `connection.extract` |
| `DataCallTool` | `ConnectionCallTool` | `connection.call` |
| `DbQueryTool` | `ConnectionPreviewTool` | `connection.preview` |
| `DataQueryTool` | `DatasetTransformTool` | `dataset.transform` |
| `DataDiffTool` | `DatasetDiffTool` | `dataset.diff` |
| `DataFetchTool` | `HttpFetchTool` | `http.fetch` |
| `RunCommandTool` | `ComputeRunTool` | `compute.run`（同类不一致，一并处理） |

`crates/ledger-agent-tools/src/tools/primitive/data/` 解散为按域子目录：`connection/`（`call`/`discover`/`extract`/`preview`）、`dataset/`（`transform`）、`http/`（`fetch`）、`project/`（`file`）。跨域共用的前导（`resolve`、`agent`、`table_ref_schema`）迁至 `tools/primitive/shared.rs`；`destination` 与 `validate_extraction_retry` 归 `connection`。

**边界**：`tools/business/orchestration/diff.rs` 只改类型名，不移动文件——把它迁入 `primitive/dataset/` 属分层变更（primitive 层承诺"单次原子通道操作"，diff 是组合对比），不在纯改名范围。

### 执行门禁（补记）

1. **IPC 拆分提交**：11 个 handler 名 + `lib.rs` 注册表 + `bindings.rs` 生成清单 + 生成 `bindings.ts` + `api.ts` 适配器 + UI 调用（14 处）+ session 契约测试字符串。不夹带行为变化。
2. **实现类型/目录下沉提交**：8 个类型改名 + `primitive/data/` 拆分 + `mod.rs`/`use` 路径调整。不夹带行为变化。
3. **注册表更新提交**：关闭 NRM-12，回填两个提交 hash。
4. 每批验证：`cargo check --workspace && cargo test --workspace && cargo fmt`、`npm run check && npm run types:check && npm run fmt:check && npm run test`。
5. 未上线不做旧命令别名或双注册兼容层；不 push，等用户明确指令。
