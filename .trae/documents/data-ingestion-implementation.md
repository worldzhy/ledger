# 数据接入实现 Spec

- 依据：ADR-011《数据接入：Extraction 与连接器契约》
- 状态：草案
- 范围：落地型接入的 v1 实现；不含调度器、CDC、写回外部系统

## 1. 结论先行

- 四分结构定稿：控制面、连接器宿主、查询工作进程、运行容器（ADR-012）
- 控制面不嵌入查询引擎、不加载第三方原生驱动；v1 允许受信、纯 Rust 连接器在控制面进程内执行
- v1 引入独立查询工作进程（内嵌 DuckDB），承担预览、SQL 与记录级对比（ADR-012、ADR-013）
- 宿主连接器 v1 覆盖三个源：PostgreSQL / SQLite（`sqlx`）、S3（`aws-sdk-s3`）、通用 HTTP（`reqwest`）
- 落地文件统一写 Parquet，使用 `arrow` + `parquet` crate，流式写入，不在内存中聚合全量
- 记录级对比是 v1 一等能力；主键进入资源契约，`keyless` 资源只支持集合 diff（ADR-013）
- 记录模型：`RunRecord`、`Extraction`、`Diff` 为独立聚合，共享 `Provenance` 值对象，运行历史只是投影（ADR-014）
- 工具面保留 `db.query`（引用型）与 `data.fetch`（原始 HTTP 通道），新增 `data.discover`、`data.extract`、`data.diff`
- 授权键为 `(connectionId, resource, action)`，`action ∈ read | write`

## 2. 依赖与分层

| 依赖 | 用途 | 原生代码 | 结论 |
| --- | --- | --- | --- |
| `sqlx`（`postgres`、`sqlite`，按需加 `mysql`） | 关系型库的 `discover` / `read` / `query` | 纯 Rust | 采用 |
| `aws-sdk-s3` | 对象列举、单对象读取、分段下载 | 纯 Rust | 采用 |
| `reqwest`（已有） | HTTP 接口资源 | 纯 Rust（rustls） | 采用 |
| `arrow` + `parquet` | 批次写入与 schema | 纯 Rust | 采用 |
| `chrono`、`sha2`、`uuid`（已有） | 时间、哈希、标识 | 纯 Rust | 沿用 |
| DuckDB | 预览、SQL、记录级对比 | 原生（仅查询工作进程） | 采用：引擎不进控制面 |
| ADBC | Snowflake / BigQuery 驱动 | 原生 | 暂缓：Snowflake 优先走 REST SQL API |
| Singer / dlt | 长尾源外部进程 | 外部运行时 | 暂缓，见待确认 |

### 2.1 控制面与计算面的分工

| 面 | 职责 | 不做什么 |
| --- | --- | --- |
| 控制面（宿主） | 连接、目录、抽取编排、授权、审计、写批次 | 不执行分析 SQL，不加载查询引擎 |
| 连接器宿主 | 取数与写批次；按次授权 | 不长期持有凭据，不写工作区 |
| 查询工作进程 | 预览、SQL、记录级对比 | 不常驻凭据，不修改数据集 |
| 运行容器 | 任意代码、建模 | 不直接访问外部源，不持有凭证 |

数据预览、SQL 与记录级对比由查询工作进程执行；控制面只用 `parquet` crate 读 schema 与元数据。跨源联邦查询将来由同一查询面承担，不进入控制面。

规则：宿主进程不得加载第三方原生驱动。将来若必须引入，只有两条路——固定版本并禁用自动加载的受信库，或隔离到外部进程。

## 3. 类型定义（`ledger-core`）

### Connection

| 字段 | 类型 | 说明 |
| --- | --- | --- |
| `connectionId` | string | `<kind>-<6 位哈希>`，创建后不变 |
| `kind` | enum | `postgres` / `sqlite` / `s3` / `http` / `snowflake` |
| `label` | string | 展示名 |
| `endpoint` | string | DSN、bucket 或 base URL；不含密钥 |
| `credentialRef` | string | 钥匙串引用 |
| `readOnly` | bool | 连接级只读约束 |
| `createdAt` | timestamp | 创建时间 |

### Resource

| 字段 | 类型 | 说明 |
| --- | --- | --- |
| `resource` | string | 连接器定义的规范名，如 `public.orders`、`s3://bucket/prefix/` |
| `kind` | enum | `table` / `object_prefix` / `http_resource` |
| `writeMode` | enum | `replace` / `append` |
| `schema` | `Schema?` | `discover` 得到；对象存储可为空 |
| `primaryKey` | `string[]` | 主键列，由 `discover` 返回或连接器声明；空数组表示 keyless，只支持集合 diff（ADR-013） |

### ExtractionRecord

即批次 `manifest.json`，是数据事件的唯一权威记录，不另存副本。

| 字段 | 说明 |
| --- | --- |
| `extractionId` | `<UTC 时间戳>-<6 位哈希>` |
| `connectionId`、`resource` | 归属 |
| `writeMode` | 本次使用的语义 |
| `status` | `committed` / `failed` |
| `schema` | 列名、数据类型、可空性 |
| `rowCount`、`bytes` | 行数与字节数 |
| `files[]` | 每项含相对路径、`sha256`、行数 |
| `logicalHash` | 行内容规范化后的哈希，用于跨文件一致性校验 |
| `cursorBefore`、`cursorAfter` | 水位 |
| `provenance` | `Provenance`（ADR-014）：`trigger`、可选 `sessionId` / `runId` / `toolCallId`、retry 来源，含起止时间 |

### 其他

- `Catalog`：`connectionId`、`resources[]`、`discoveredAt`、`fingerprint`
- `ExtractionCursor`：`connectionId`、`resource`、`cursor`（连接器自定义 JSON）、`updatedAt`、`lastExtractionId`
- `Dataset`：`connectionId`、`resource`、`writeMode`、`batches[]`、`resolvedFrom`
- `ConnectorError`：见第 9 节的错误码

### TableRef

| 变体 | 字段 |
| --- | --- |
| `ExtractionBatch` | `connectionId`、`resource`、`extractionId` |
| `WorkspaceFile` | `path`、`sha256` |
| `QueryResult` | `queryId`、`resultRef` |

### DiffRecord

| 字段 | 说明 |
| --- | --- |
| `diffId` | `<UTC 时间戳>-<6 位哈希>` |
| `left`、`right` | `TableRef` |
| `mode` | `keyed` / `set` |
| `keyColumns` | 键匹配时的主键列 |
| `schemaDelta` | 仅一侧存在的列 |
| `counts` | `added` / `removed` / `changed` / `unchanged` |
| `resultRef` | 结果 Parquet 相对路径 |
| `logicalHash` | 结果规范化后的哈希 |
| `provenance` | `Provenance`（ADR-014），含起止时间 |

## 4. 存储布局

```
.ledger/connections/<connectionId>/connection.json
.ledger/connections/<connectionId>/catalog.json
.ledger/connections/<connectionId>/cursors.json

.ledger/extractions/<connectionId>/<resource>/<extractionId>/manifest.json
.ledger/extractions/<connectionId>/<resource>/<extractionId>/part-0001.parquet
.ledger/extractions/_staging/<extractionId>/

.ledger/diffs/<diffId>/manifest.json
.ledger/diffs/<diffId>/result.parquet
.ledger/diffs/_staging/<diffId>/
```

规则：

- `connection.json` 只存 `credentialRef`，任何情况下不写密钥
- 批次先写 `_staging/<extractionId>/`，`manifest.json` 最后写，写完后原子 rename 到正式目录
- 只有含 `manifest.json` 且 `status = committed` 的目录可见；`_staging` 对查询不可见
- 启动时清理超过 24 小时且无 `manifest.json` 的 `_staging` 目录
- 已提交批次永不修改、永不删除；`Dataset` 只是解析结果，不落盘
- diff 结果同样不可变；输入批次不因 diff 改变；`_staging` 对查询不可见

## 5. 连接器契约

```rust
#[async_trait]
pub trait Connector: Send + Sync {
    fn kind(&self) -> ConnectorKind;
    async fn discover(&self, conn: &Connection, auth: &ResolvedAuth)
        -> Result<Catalog, ConnectorError>;
    async fn read(&self, req: &ExtractionRequest, auth: &ResolvedAuth,
                  sink: &mut BatchSink)
        -> Result<ReadOutcome, ConnectorError>;
    async fn query(&self, req: &QueryRequest, auth: &ResolvedAuth)
        -> Result<QueryOutcome, ConnectorError>;
}
```

约束：

- 连接器不接触钥匙串，只接收宿主解析后的 `ResolvedAuth`
- 连接器不写 `.ledger`，只向 `BatchSink` 推送 Arrow 批次；路径、manifest、rename 由宿主负责
- `BatchSink` 按批写 Parquet，同时累计行数、字节数、`sha256` 与 `logicalHash`
- `read` 一次只处理一个 `resource`；多资源由编排层拆成多次 `extraction`
- 失败时返回结构化错误码，不返回宿主堆栈与密钥

## 6. 幂等与水位

- `cursor` 对宿主是不透明 JSON，由连接器解释
- `read` 返回 `cursorAfter`；宿主先提交批次（rename + manifest），成功后写 `cursors.json`
- 崩溃在提交与写水位之间：批次可见，水位未推进，下次会重复读取该区间；重跑产生新 `extractionId`，`logicalHash` 可判断是否重复
- 重试由调用方显式发起，`trigger = retry` 并记录 `sourceExtractionId`，不自动重试
- `Dataset` 解析：
  - `replace`：取最新 `committed` 批次
  - `append`：取全部 `committed` 批次，按 `extractionId` 排序 union
- 同一源、同一水位重跑时，`logicalHash` 应一致；不一致由校验流程报告，不静默覆盖

### 6.1 记录级对比

- 输入是两个 `TableRef`；两侧必须同为表格数据，非表格输入先由运行容器规范化
- 输入必须内容固定：`WorkspaceFile` 校验 `sha256`，变化报 `INPUT_CHANGED`；`QueryResult` 必须是已物化的不可变结果
- `Dataset` 先解析为具体 `extractionId`，不把数据集本身当输入
- 默认键匹配：按 `keyColumns` 做 FULL OUTER JOIN，输出 `added` / `removed` / `changed` / `unchanged`；两侧键必须唯一，重复键报 `DUPLICATE_KEY`
- `keyless` 资源只支持集合 diff：双向 `EXCEPT ALL`，只输出 `added` / `removed`
- `append` 比较两个批次的内容，即两次增量之间的差异，不构造快照
- `replace` 比较两次全量快照
- 不同 `writeMode` 的批次不能直接比较，报 `WRITE_MODE_MISMATCH`
- schema 漂移：共有列参与比较，仅一侧存在的列记入 `schemaDelta`；键列必须两侧都存在
- 结果写入 `.ledger/diffs/<diffId>/`，不可变，不产生 `Dataset`
- 结果文件使用 `_change_type` 列：`added` / `removed` / `changed_before` / `changed_after`
- `changed` 键输出两行，分别携带变更前后的值；`unchanged` 只计数，不写行
- 排序按主键，再按 `_change_type` 固定顺序（`removed` → `changed_before` → `changed_after` → `added`）
- 同一对输入与主键重复执行，`logicalHash` 应一致

## 7. 授权与审批

- 键：`(connectionId, resource, action)`，`action ∈ read | write`
- `read` 覆盖 `discover`、`query`、`extract`；`write` 预留给将来写回外部系统的连接器
- `.ledger/policy.json` 的 grants 结构改为上述三元组，并保留连接指纹；DSN 或端点变化后旧授权失效
- 审批卡片四项固定：做什么、对谁做、影响范围、能否撤销
- `extract` 的影响范围写：资源、起始水位、目标目录、行数未知（完成后回填）
- 系统未上线，旧 `(tool, target, category)` 授权直接作废，不做迁移

## 8. 工具面

| 工具 | 输入 | 输出 |
| --- | --- | --- |
| `data.discover` | `connectionId` | `catalogFingerprint`、资源数、每个资源的名称与 schema 摘要 |
| `data.extract` | `connectionId`、`resource`、可选 `cursor` | `extractionId`、`rowCount`、`bytes`、`sha256`、`dataset` |
| `data.diff` | `left`、`right`（`TableRef`）、可选 `keyColumns` | `diffId`、`mode`、`counts`、`resultRef` |
| `db.query` | 沿用现有定义 | 沿用现有定义，实现改为走引用型连接器 |
| `data.fetch` | 沿用现有定义 | 保留为原始 HTTP 通道，不参与数据集语义 |

`data.fetch` 的产物仍归会话，不隐式提升为数据集；要复用必须显式 `data.extract`。

`data.diff` 只读本地数据集与工作区文件，不触发外部授权；结果仍写审计。

## 9. 错误码

| 码 | 含义 | 可重试 |
| --- | --- | --- |
| `AUTH_FAILED` | 凭证无效或过期 | 否 |
| `RESOURCE_NOT_FOUND` | 资源不存在或目录已变 | 否 |
| `SCHEMA_MISMATCH` | 返回 schema 与目录不一致 | 否 |
| `CURSOR_INVALID` | 水位无法解析或源不支持 | 否，需重置 |
| `RATE_LIMITED` | 被源限流 | 是，需退避 |
| `NETWORK` | 连接或传输失败 | 是 |
| `TOO_LARGE` | 超过单批上限 | 否，需调小范围 |
| `READ_BUSY` | 同一资源正在抽取 | 是，稍后重试 |
| `WRITE_CONFLICT` | 目标批次已存在 | 否 |
| `DUPLICATE_KEY` | 键匹配时一侧主键不唯一 | 否 |
| `KEY_MISSING` | 键列缺失或类型不兼容 | 否 |
| `INPUT_CHANGED` | 输入文件内容与记录的 `sha256` 不一致 | 否 |
| `WRITE_MODE_MISMATCH` | 两个批次的 `writeMode` 不同 | 否 |
| `UNSUPPORTED_INPUT` | 输入不是表格数据 | 否 |
| `INTERNAL` | 宿主内部错误 | 否 |

不自动重试，由编排层或用户决定；错误信息不回传宿主路径与凭证。

## 10. 并发与锁

- 按 `(connectionId, resource)` 持有异步互斥锁；并发抽取同一资源直接返回 `READ_BUSY`，不排队
- `discover` 按 `connectionId` 串行
- 不引入工作区全局锁：批次写在 `.ledger/extractions`，`_staging` 不可见，读方只看到已提交批次
- `cursors.json` 写入走临时文件 + rename，避免半写

## 11. 溯源

- 图新增节点：`Extraction`、`Dataset`、`Diff`
- 边：`Connection → Extraction`、`Extraction → 批次文件`、`Extraction → Dataset`（被选为当前版本时）
- 边：`Diff → 左输入`、`Diff → 右输入`、`Diff → 结果文件`
- 工具调用仍写 `tool-calls.jsonl`，记录字节数与产物哈希；`manifest.json` 是数据事件的权威记录
- 会话产物与数据集批次严格分离，见 ADR-011 决策六
- Activity 视图按时间合并 `RunRecord`、`Extraction`、`Diff`，只是读取投影，不落统一表（ADR-014）

## 12. 测试

- 假连接器：不联网，验证编排、manifest、锁、错误映射
- 每个连接器的契约测试：`discover`、空结果、带水位增量、认证失败、限流、schema 变化
- 崩溃测试：写入 staging 后杀掉进程，确认数据集不可见、重启后清理
- 一致性测试：同源同水位重跑，`logicalHash` 相同；文件级 `sha256` 允许因 Parquet 元数据不同而不同
- 并发测试：两个抽取抢同一资源，一个成功、一个 `READ_BUSY`
- 授权测试：授予、撤销、连接指纹变化后失效
- diff 契约测试：added / removed / changed / unchanged；重复键报 `DUPLICATE_KEY`；keyless 集合 diff；schema 漂移
- diff 确定性：同一对输入与主键重复执行，`logicalHash` 一致

## 13. 分阶段

| 阶段 | 内容 | 完成判据 |
| --- | --- | --- |
| P1 | 类型、存储布局、`BatchSink`、假连接器、查询工作进程、记录级对比、三个工具入口 | 契约测试通过，无真实网络 |
| P2 | PostgreSQL 连接器；`db.query` 改为走连接器 | 真实库上的契约测试通过，行为与现状一致 |
| P3 | S3 连接器 | 列举、分页、单对象读取、限流处理通过 |
| P4 | HTTP 接口连接器 | 分页、游标、错误映射通过 |
| P5 | Snowflake REST SQL API | 按需启动，原生驱动不进宿主 |

## 14. 待确认

- 工具入口命名：`data.discover` / `data.extract` / `data.diff`，还是并入统一的 `data.*` 入口
- 首版是否需要外部连接器进程（Singer / dlt），以及其消息编码
- S3 认证方式：桌面环境只有静态密钥与可选会话令牌，是否接受
- `db.query` 在 P2 改为连接器实现，还是先保持现状、等 P3 后统一
