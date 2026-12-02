# 数据接入实现 Spec

- 依据：ADR-011《数据接入：Extraction 与连接器契约》
- 状态：P1–P5 已完成；P1–P4 已验收（离线契约测试、真实连接器宿主端到端、Docker PostgreSQL 契约），P5 通过模拟 SQL API 的契约测试
- 范围：落地型接入的 v1 实现；不含调度器、CDC、写回外部系统

## 1. 结论先行

- 四分结构定稿：控制面、连接器宿主、查询工作进程、运行容器（ADR-012）
- 控制面不嵌入查询引擎、不加载第三方原生驱动、不加载连接器实现；连接器一律在独立连接器宿主进程执行（ADR-012）
- v1 引入独立查询工作进程，承担预览、SQL 与记录级对比；P1 的记录级对比由纯 Rust 在 Parquet 上执行，查询引擎可替换（ADR-012）
- 连接器宿主覆盖五类源：PostgreSQL、SQLite（`sqlx`）、S3（`aws-sdk-s3`）、HTTP（`reqwest`）、Snowflake（REST SQL API）
- 落地文件统一写 Parquet，使用 `arrow` + `parquet` crate，流式写入，不在内存中聚合全量
- 记录级对比是 v1 一等能力；主键进入资源契约，`keyless` 资源只支持集合 diff（ADR-013）
- 记录模型：`RunRecord`、`Extraction`、`Diff` 为独立聚合，共享 `Initiator` 值对象，`retryOf` 独立记录，运行历史只是投影（ADR-014）
- diff 成功与失败都写 `DiffRecord`；输入在引用期间禁止清理（ADR-013、ADR-014）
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
| 查询引擎（P1 纯 Rust，DuckDB 候选） | 预览、SQL、记录级对比 | P1 无原生依赖 | 采用：引擎不进控制面，可替换 |
| Snowflake REST SQL API（`reqwest`） | Snowflake 的发现与抽取 | 纯 Rust（JSON over HTTPS） | 采用：PAT 认证，不使用原生驱动 |
| ADBC | Snowflake / BigQuery 驱动 | 原生 | 暂缓：Snowflake 优先走 REST SQL API |
| Singer / dlt | 长尾源外部进程 | 第三方运行时 | 不采用：不引入第三方连接器运行时；第一方连接器宿主是架构组成部分（ADR-011、ADR-012） |

### 2.1 控制面与计算面的分工

| 面 | 职责 | 不做什么 |
| --- | --- | --- |
| 控制面（主进程） | 连接、目录、抽取编排、授权、审计、校验并提交批次、推进水位 | 不执行分析 SQL，不加载查询引擎，不加载连接器 |
| 连接器宿主 | 取数并写入控制面给定的暂存目录；按次接收凭证 | 不长期持有凭据，不写工作区，不写 `.ledger` 元数据，不提交批次 |
| 查询工作进程 | 预览、SQL、记录级对比 | 不常驻凭据，不修改数据集 |
| 运行容器 | 任意代码、建模 | 不直接访问外部源，不持有凭证 |

数据预览、SQL 与记录级对比由查询工作进程执行；控制面只用 `parquet` crate 读 schema 与元数据。跨源联邦查询将来由同一查询面承担，不进入控制面。

规则：任何进程不得加载第三方原生驱动；连接器宿主只承载受信、可审计的第一方实现，纯 Rust 优先。第三方连接器运行时与原生驱动类源不接入。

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

S3 认证：接受静态访问密钥与可选会话令牌，存于钥匙串；不支持实例角色或外部凭证代理。凭证是单个 JSON 对象：`accessKeyId`、`secretAccessKey`、可选 `sessionToken`、`region`（缺省 `us-east-1`）与 `endpoint`（MinIO 等兼容存储；配置后使用 path-style 寻址）。连接 `endpoint` 固定写 `s3://bucket[/prefix]`，环境参数不进入连接标识。

控制面配置：`ConnectionProfile` 与 `Connection` 同形，另存 `endpoint`（SQL 为空，DSN 在钥匙串；S3 为 `s3://bucket[/prefix]`；HTTP 为完整绝对 URL）。S3/HTTP 的凭证以连接器约定的 JSON 存入钥匙串，HTTP 允许空凭证。连接测试对 SQL 执行 `SELECT 1`，对 S3/HTTP 执行 `Discover`。授权指纹包含 endpoint，修改地址会使既有连接授权失效；SQL 的 endpoint 为空，沿用旧指纹。

S3 资源粒度：前缀下每个 `.parquet` 对象是一个资源，规范名为 `s3://bucket/key`，`kind` 为 `object_prefix`、`writeMode` 为 `replace`、`primaryKey` 为空。`discover` 分页列举对象，只用两次 Range GET 读取 Parquet 尾部与 footer 推导 schema，不下载数据；非 `.parquet` 对象跳过，损坏的 Parquet 直接报 `UNSUPPORTED_FORMAT`。`Extract` 下载该对象并把 Arrow 批次原样写入规范 sink，schema 不一致返回 `SCHEMA_MISMATCH`；单对象上限 512 MiB。对象存储不支持 `Query`。

HTTP 认证与资源语义：一个连接对应一个端点，`endpoint` 是完整绝对 URL（不含内嵌凭证与 fragment），资源名为该 URL 的 origin-form 路径与查询串，`kind` 为 `http_resource`。只支持 `GET` 与只读连接。响应必须是 JSON 对象数组，默认在顶层，可用凭证 JSON 的 `dataPath`（点分路径）指向嵌套数组；数组元素必须为对象。凭证是单个 JSON 对象：`bearer`、`username`/`password`、固定 `headers`、`dataPath`、`pagination` 与可选 `primaryKey`；`bearer` 与 `username` 互斥，固定头不得重复声明 `Authorization`。

HTTP 分页与水位：分页只支持 next-token。`pagination` 可配置 `tokenParam`（请求参数名，缺省 `cursor`）、`tokenPath`（响应字段，缺省先找 `next` 再找 `nextCursor`）、`limitParam`/`pageSize`（需要页大小的接口）。游标是 `{ "token": "…" }`，`Extract` 从该 token 开始；读到没有 next token 为止，`cursorAfter` 为最后一页使用的 token，未提供过 token 时为空。重放最后一页属于第 6 节允许的重叠。

HTTP 发现与类型：`discover` 请求第一页并据此推断 schema：布尔→`BOOLEAN`、整数→`INT64`、小数→`DOUBLE`、字符串→`STRING`，整数与小数混合宽化为 `DOUBLE`，其余混合、嵌套对象/数组报 `UNSUPPORTED_TYPE`，超出 `INT64` 的整数报 `TYPE_OUT_OF_RANGE`；所有推断列标记可空，空样本页报 `UNSUPPORTED_FORMAT`。`primaryKey` 只来自凭证声明，未声明即 keyless。`writeMode` 固定 `append`；抽取按声明 schema 严格转换，类型漂移报 `TYPE_MISMATCH`。HTTP 资源不支持 `Query`。

Snowflake 认证与资源语义：一个连接对应一个 schema，`endpoint` 是账号 URL（`https://<org>-<account>.snowflakecomputing.com`）。凭证是单个 JSON 对象：`token`（programmatic access token）、`database`、`schema`，可选 `warehouse` 与 `role`。发现通过 `INFORMATION_SCHEMA.COLUMNS` 与 `TABLE_CONSTRAINTS`/`KEY_COLUMN_USAGE` 读取列与主键，资源名为 `database.schema.table`，`kind` 为 `table`、`writeMode` 为 `replace`、游标为空；含 `GEOGRAPHY`/`GEOMETRY`/`VECTOR` 或未知类型的表整表跳过。`Extract` 用 `TO_VARCHAR` 投影全部列并整表读取：同步返回 200 直接使用，202 时按 1 秒轮询 `GET /api/v2/statements/{handle}`，再按 `partitionInfo` 顺序下载其余分区；单条语句超时 300 秒，宿主仍可取消。类型映射：`NUMBER`（scale 为 0 且 precision ≤ 18）→ `INT64`，其余 `NUMBER` → `DECIMAL(p,s)`；`REAL`/`FLOAT` → `DOUBLE`；`TEXT` → `STRING`；`BOOLEAN` → `BOOLEAN`；`DATE` → `DATE`；`TIME` 与 `VARIANT`/`OBJECT`/`ARRAY` → `STRING`；`TIMESTAMP_NTZ` → `TIMESTAMP_WITHOUT_TIMEZONE`；`TIMESTAMP_LTZ`/`TIMESTAMP_TZ` → `TIMESTAMP_WITH_TIMEZONE`；`BINARY` → `BINARY`（HEX）。Snowflake 资源不支持 `Query`。

### Resource

| 字段 | 类型 | 说明 |
| --- | --- | --- |
| `resource` | string | 连接器定义的规范名，如 `public.orders`、`s3://bucket/prefix/`、`/v1/orders?status=open` |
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
| `primaryKey` | 写入时解析并固化的主键列；空数组表示 keyless，diff 只读此处声明 |
| `cursorBefore`、`cursorAfter` | 水位 |
| `initiatedBy` | `Initiator`（ADR-014）：`agent` 或 `manual` |
| `retryOf`、`runId` | 可选的重试来源与容器运行标识 |
| `startedAt`、`finishedAt` | 起止时间 |

### 其他

- `Catalog`：`connectionId`、`resources[]`、`discoveredAt`、`fingerprint`
- `ExtractionCursor`：`connectionId`、`resource`、`cursor`（连接器自定义 JSON）、`updatedAt`、`lastExtractionId`
- `Dataset`：`connectionId`、`resource`、`writeMode`、`batches[]`、`resolvedFrom`
- `ConnectorError`：见第 9 节的错误码

### DatasetRef

| 变体 | 字段 |
| --- | --- |
| `ExtractionBatch` | `connectionId`、`resource`、`extractionId` |
| `WorkspaceFile` | `path`、`sha256` |
| `QueryResult` | `queryId`、`sha256` |

### DiffRecord

| 字段 | 说明 |
| --- | --- |
| `diffId` | `<UTC 时间戳>-<6 位哈希>` |
| `left`、`right` | `DatasetRef` |
| `keyColumns` | 规范化后的键列；空数组表示集合比较 |
| `schemaDelta` | `leftOnly` 与 `rightOnly`，每项含列名与逻辑类型，按列名升序 |
| `counts` | `added` / `removed` / `changed` / `unchanged`；`changed` 与 `unchanged` 按键计数，其余按行；集合比较时 `changed` 与 `unchanged` 为 0 |
| `resultRef` | 结果 Parquet 相对路径；仅成功时存在 |
| `resultHash` | 结果文件字节哈希；仅成功时存在 |
| `logicalHash` | 规范字节流哈希；仅成功时存在，编码见 ADR-015 决策四 |
| `status` | `succeeded` / `failed` |
| `errorCode` | 仅失败时存在 |
| `initiatedBy`、`retryOf` | 发起者与重试来源（ADR-014） |
| `startedAt`、`finishedAt` | 起止时间 |

失败记录只保留 `diffId`、两侧输入、`status`、`errorCode`、`initiatedBy`、`retryOf` 与起止时间。

## 4. 存储布局

```
.ledger/connections/<connectionId>/connection.json
.ledger/connections/<connectionId>/catalog.json
.ledger/connections/<connectionId>/cursors.json

.ledger/extractions/<connectionId>/<resource>/<extractionId>/manifest.json
.ledger/extractions/<connectionId>/<resource>/<extractionId>/part-0001.parquet
.ledger/extractions/_staging/<extractionId>/

.ledger/queries/<queryId>/result.parquet
.ledger/queries/_staging/<queryId>/

.ledger/diffs/<diffId>/manifest.json
.ledger/diffs/<diffId>/result.parquet
.ledger/diffs/_staging/<diffId>/
```

规则：

- `<resource>` 是编码后的单段目录名：仅保留 ASCII 字母、数字、`.`、`-`、`_`，其余字节写成大写 `%XX`；资源名为 `.` 或 `..` 时整体编码为 `%2E` / `%2E%2E`
- `connection.json` 只存 `credentialRef`，任何情况下不写密钥
- 批次先写 `_staging/<extractionId>/`，`manifest.json` 最后写，写完后原子 rename 到正式目录
- 抽取批次只有含 `manifest.json` 且 `status = committed` 的目录可见；diff 目录含 `manifest.json` 即记录可见，`status = succeeded` 时才有 `result.parquet`；`_staging` 对查询不可见
- 启动时清理超过 24 小时且无 `manifest.json` 的 `_staging` 目录
- 已提交批次永不修改；删除前必须检查 DiffRecord 引用，有引用则拒绝；`Dataset` 只是解析结果，不落盘
- 宿主流式写入结果文件：`preview` 最多写行数上限并报告是否截断；`materialized` 必须完整写入，越限即 `TOO_LARGE` 并删除半成品
- 查询结果与 diff 结果同样不可变；`_staging` 对查询不可见
- 清理抽取批次、查询结果或工作区文件前检查 DiffRecord 引用，被引用期间禁止清理（ADR-013、ADR-014）

## 5. 连接器宿主契约

连接器宿主是独立进程，控制面只持有客户端。进程内的 `Connector` trait 是宿主内部实现接口，不是跨进程契约。

### 5.1 传输与信封

- 标准输入输出上的逐行 JSON：每次请求一行，每次响应一行
- 信封字段：`version`、`requestId`、`deadlineMs`、`sessionId`、`toolCallId`；命令字段 `command` 与该命令的 `payload` 平铺在同一对象中
- 请求与响应都是封闭枚举：一个命令只能与自己的载荷配对，无法构造出“命令与载荷不符”的行
- 失败响应只携带共享错误码与消息；是否可重试由错误码推导，不占线上字段；协议版本不匹配返回 `VERSION_UNSUPPORTED`

### 5.2 命令

| 命令 | 请求 | 响应 |
| --- | --- | --- |
| `Discover` | 连接、凭证 | `Catalog`、目录指纹 |
| `Extract` | 连接、凭证、资源名、规范 schema、水位、暂存目录、文件前缀、行数上限 | 文件列表、总行数、总字节、每文件 `sha256`、实际 schema 哈希、新水位 |
| `Query` | 连接、凭证、单条只读语句、可选按位绑定的 `params`（对应 `$1`、`$2`…）、`output`（`preview` 或 `materialized`，均含结果路径与行数上限） | `preview`：结果文件、列信息、行数、截断标志、`sha256`；`materialized`：结果文件、列信息、行数、`sha256` |
| `Health` | 无 | 协议版本、支持的连接类型列表；列表不得为空，按连接类型声明顺序输出（与注册顺序无关） |
| `Cancel` | 请求标识 | 是否已中止 |

`data.fetch` 不在该契约内，仍是独立受控工具；HTTP 类源按连接与资源接入，走 `Extract`。

### 5.3 数据与路径

- 宿主只允许写请求给出的暂存目录与结果路径，其他路径一律拒绝
- 批次允许多文件，文件名前缀由控制面指定，宿主不得改名
- 分片命名为 `<前缀>-NNNN.parquet`，序号从 `0001` 起、最多 `9999`；序号越界即 `INVALID_REQUEST`
- 控制面校验暂存目录中的文件集合与响应文件列表完全一致，多写、少写或重复列出都记 `INTERNAL` 失败记录
- `Extract` 必须按传入的规范 schema 写 Parquet，无法表达时返回 `TYPE_MISMATCH`
- 控制面读回 Parquet 元数据计算 schema 哈希，与响应中的实际哈希及本地声明比对，不一致记 `SCHEMA_MISMATCH` 失败记录
- 行回放、`logicalHash`、manifest、原子改名提交、水位推进与失败记录全部由控制面负责，宿主不参与
- 超过行数上限的批次整批拒绝（`TOO_LARGE`），宿主删除已写分片，不留半成品
- `Query` 同样流式写入请求给出的结果路径：`preview` 最多写行数上限并报告是否截断；`materialized` 必须完整写入，越限返回 `TOO_LARGE` 并删除半成品；`params` 按位置绑定占位符，标量保持原生类型，数组与对象绑定为 JSONB，null 绑定为文本 NULL

### 5.4 凭证

- 控制面按次从钥匙串解析，以不透明 JSON 传入；宿主在请求结束即丢弃，不缓存、不落盘、不写日志
- 宿主不接触钥匙串

### 5.5 并发与故障

- 逐行读取请求，每个合法请求独立任务；响应按 `requestId` 关联，允许乱序
- 同一连接同时只处理一个请求，`try_lock` 失败返回 `READ_BUSY`，不排队
- `Cancel` 与 `deadlineMs` 由宿主与请求竞争取消；中止后删除半成品分片或结果文件
- 单个请求内的 panic 只影响该请求，映射为 `INTERNAL`，宿主继续服务
- 不再依赖进程内连接器实现：控制面在真实连接器就绪前明确返回 `CONNECTOR_UNAVAILABLE`
- 宿主崩溃：在途请求失败并标记，暂存目录按无 manifest 清理，不回退为进程内执行
- 启动时执行 `Health`；失败则 `data.discover`、`data.extract`、`db.query` 返回明确错误，不静默降级；注册表为空或同一连接类型注册了多个实现时宿主拒绝启动，控制面随之启动失败并记录原因（ADR-012 决策三）

## 6. 幂等与水位

- 起点选择：调用显式传入的 `cursor` 优先；未传时沿用该（连接、资源）上一次成功提交后写入的水位；没有任何已存水位时从头读取
- 全量重读不是缺省行为：不得因水位缺失、读取失败或参数缺省自动全量；P1 由调用方显式传入连接器定义的起点水位发起
- 水位仅在批次提交成功（rename + manifest）后推进；失败或崩溃不推进，重跑从旧水位开始
- 已存水位是恢复点，不是数据快照；重跑读取的外部区间允许重叠，重复由主键唯一性与 `logicalHash` 识别
- `cursor` 对宿主是不透明 JSON，由连接器解释
- `read` 返回 `cursorAfter`；控制面先提交批次（rename + manifest），成功后写 `cursors.json`
- 崩溃在提交与写水位之间：批次可见，水位未推进，下次会重复读取该区间；重跑产生新 `extractionId`，`logicalHash` 可判断是否重复
- 重试由调用方显式发起，写入 `retryOf` 指向原记录，不自动重试
- `Dataset` 解析：
  - `replace`：取最新 `committed` 批次
  - `append`：取全部 `committed` 批次，按 `extractionId` 排序 union
- 同一源、同一水位重跑时，`logicalHash` 应一致；不一致由校验流程报告，不静默覆盖
- `logicalHash` 行序：有键批次按规范化后的主键列顺序逐列升序；无键批次按规范化后的列名顺序逐列升序，NULL 排在最后
- `logicalHash` 在批次写入完成后由控制面读取 Parquet 计算；Parquet 写入保持流式，manifest 最后写

### 6.1 记录级对比

- 输入是两个 `DatasetRef`；两侧都必须是符合 ADR-015 的规范 Parquet。CSV、XLSX 由运行容器先转换为 Parquet，直接传入报 `UNSUPPORTED_FORMAT`；含嵌套类型报 `UNSUPPORTED_TYPE`
- 输入必须内容固定：`WorkspaceFile` 校验 `sha256`，变化报 `INPUT_CHANGED`；`QueryResult` 必须是已物化的不可变结果，文件缺失或 `sha256` 不一致报 `INPUT_CHANGED`
- `Dataset` 先解析为具体 `extractionId`，不把数据集本身当输入
- 比较方式由键推导，不是调用方参数：
  - 两侧都有键：键匹配，按规范化后的 `keyColumns` 做 FULL OUTER JOIN，输出 `added` / `removed` / `changed` / `unchanged`
  - 两侧都无键：集合比较，双向 `EXCEPT ALL`，NULL 视为相等（not-distinct），只输出 `added` / `removed`
  - 一侧有键、一侧无键：报 `KEY_MISMATCH`
- 两侧都是抽取批次时，`keyColumns` 必须等于两侧批次各自固化声明的主键，不得覆盖
- 任一侧是 `WorkspaceFile` 或 `QueryResult` 时，`keyColumns` 必须显式声明；空数组表示集合比较
- `keyColumns` 按列名 UTF-8 字节序规范化；调用方给出的顺序不影响语义，两侧规范化后必须相等
- 非键列使用 `IS DISTINCT FROM` 比较，两侧 NULL 视为相同；键列出现 NULL 报 `NULL_KEY`
- 键列必须两侧都存在，缺失报 `MISSING_KEY_COLUMN`；对应列类型必须严格相等，否则报 `TYPE_MISMATCH`（ADR-015）
- 键匹配时每侧主键必须唯一，重复报 `DUPLICATE_KEY`，不静默去重；有键的 `append` 批次内部同样要求唯一，提交时拒绝
- `append` 比较两个批次的内容，即两次增量之间的差异，不构造快照
- `replace` 比较两次全量快照
- 两侧均为抽取批次且 `writeMode` 不同时报 `WRITE_MODE_MISMATCH`；任一侧是 `WorkspaceFile` 或 `QueryResult` 时该规则不适用
- schema 漂移：共有列参与比较，仅一侧存在的列记入 `schemaDelta`（`leftOnly` / `rightOnly`），不参与行分类；`schemaDelta` 每项含列名与逻辑类型，按列名升序
- 结果 schema 是两侧 schema 的并集：按列名合并，共有列与键列类型严格一致，单侧列在缺失侧填 NULL；列顺序为 `_change_type` 在前，其余数据列按列名升序
- `_change_type` 为保留列名，输入含同名列报 `RESERVED_COLUMN`，不做自动改名
- 结果写入 `.ledger/diffs/<diffId>/`，不可变，不产生 `Dataset`；空结果仍写 `result.parquet`
- 结果文件使用 `_change_type` 列：`added`（右侧独有）/ `removed`（左侧独有）/ `changed_before`（左侧行）/ `changed_after`（右侧行）
- `changed` 输出完整行，按键计数；`unchanged` 按键计数，不写行
- 排序：按规范化后的 `keyColumns` 顺序逐列升序，同一键按 `added` → `removed` → `changed_before` → `changed_after`；集合比较按并集 schema 的全列升序，NULL 排在最后；字符串按 UTF-8 字节序
- `logicalHash` 的 schema 哈希、值编码、行帧与列顺序遵循 ADR-015 决策四；头部字段与行序遵循 ADR-013 决策五；集合比较的 `changed` 与 `unchanged` 计数为 0
- 失败 diff 同样写 `DiffRecord`，`status = failed`，不含结果字段
- 同一对输入与主键重复执行，`logicalHash` 应一致
- 输入被 DiffRecord 引用期间不得清理；清理前检查引用（ADR-013、ADR-014）

## 7. 授权与审批

- 键：`(connectionId, resource, action)`，`action ∈ read | write`
- `resource = "*"` 表示整连接；`*` 授权覆盖该连接的全部资源，单项资源授权不覆盖 `*` 操作（`discover` 与未声明资源的只读查询使用 `*`）
- `read` 覆盖 `discover`、`query`、`extract`；`write` 预留给将来写回外部系统的连接器
- `.ledger/policy.json` 升级为 version 2：`connectionGrants` 存上述三元组并保留连接指纹；`grants` 保留给非连接工具（`data.fetch`、`container.run`、`workspace.write`、`model.infer`）沿用 ADR-007 三元组
- 连接指纹是规划时的目标键；DSN 或端点变化后旧连接授权失效
- `data.diff` 是本地只读：不提供“项目内永久允许”选项，每次一次性确认，审计照常记录
- 审批卡片四项固定：做什么、对谁做、影响范围、能否撤销
- `extract` 的影响范围写：资源、起始水位、目标目录、行数未知（完成后回填）
- 系统未上线，旧 `(tool, target, category)` 授权不再对连接类工具生效，不做迁移；旧 `grants` 仅继续作用于非连接工具

## 8. 工具面

| 工具 | 输入 | 输出 |
| --- | --- | --- |
| `data.discover` | `connectionId` | `catalogFingerprint`、资源数、每个资源的名称与 schema 摘要 |
| `data.extract` | `connectionId`、`resource`、可选 `cursor`、可选 `retryOf`（`RecordRef`） | `extractionId`、`rowCount`、`bytes`、`sha256`、`dataset` |
| `data.diff` | `left`、`right`（`DatasetRef`）、可选 `keyColumns`、可选 `retryOf`（`RecordRef`） | `diffId`、`keyColumns`、`counts`、`resultRef`；失败时返回 `diffId` 与 `errorCode` |
| `db.query` | 沿用现有定义 | 沿用现有定义，实现改为经连接器宿主的 `Query` 命令；旧直连实现一次性删除，不保留并存路径 |
| `data.fetch` | 沿用现有定义 | 保留为原始 HTTP 通道，不参与数据集语义 |

- `data.diff` 的 `keyColumns` 对 `WorkspaceFile` 与 `QueryResult` 是必填，空数组表示集合比较
- `data.diff` 失败时同样写 `DiffRecord`，返回 `diffId` 与 `errorCode`

`data.fetch` 的产物仍归会话，不隐式提升为数据集；要复用必须显式 `data.extract`。

`data.diff` 只读本地数据集与工作区文件，不触发外部授权；结果仍写审计。

## 9. 错误码

| 码 | 含义 | 可重试 |
| --- | --- | --- |
| `INVALID_REQUEST` | 信封或载荷不合法 | 否 |
| `VERSION_UNSUPPORTED` | 请求的协议版本与宿主不一致 | 否 |
| `CONNECTOR_UNAVAILABLE` | 没有该连接类型的连接器实现 | 否 |
| `RESOURCE_NOT_FOUND` | 资源不存在或目录已变 | 否 |
| `SCHEMA_MISMATCH` | 返回 schema 与目录不一致 | 否 |
| `WRITE_CONFLICT` | 目标批次已存在 | 否 |
| `READ_BUSY` | 同一连接或资源正在抽取 | 是，稍后重试 |
| `DUPLICATE_KEY` | 键匹配时一侧主键不唯一 | 否 |
| `NULL_KEY` | 键列出现 NULL | 否 |
| `KEY_MISMATCH` | 两侧键不一致，或一侧有键一侧无键 | 否 |
| `MISSING_KEY_COLUMN` | 键列在一侧不存在 | 否 |
| `TYPE_MISMATCH` | 对应列的逻辑类型不严格相等 | 否 |
| `TYPE_OUT_OF_RANGE` | 值超出目标逻辑类型范围 | 否 |
| `UNSUPPORTED_TYPE` | 源类型无法映射到 ADR-015 的逻辑类型 | 否 |
| `UNSUPPORTED_FORMAT` | 输入不是规范 Parquet | 否 |
| `INPUT_CHANGED` | 输入文件内容与记录的 `sha256` 不一致 | 否 |
| `WRITE_MODE_MISMATCH` | 两个批次的 `writeMode` 不同 | 否 |
| `RESERVED_COLUMN` | 输入包含保留列名 `_change_type` | 否 |
| `TOO_LARGE` | 超过单批或单次查询上限 | 否，需调小范围 |
| `TIMEOUT` | 超过请求预算 `deadlineMs` | 是 |
| `UNAUTHORIZED` | 凭证无效或无权访问 | 否 |
| `UNREACHABLE` | 连接或传输失败 | 是 |
| `CANCELLED` | 请求被 `Cancel` 中止 | 否 |
| `INTERNAL` | 宿主内部错误 | 否 |

错误码真源是 `ledger-codes` 的 `ErrorCode` 枚举（`ledger-connector` 直接重导出）；本表与之逐项一致，线上编码即枚举的 `SCREAMING_SNAKE_CASE` 拼写。是否可重试由 `ErrorCode::retryable()` 推导，只有 `READ_BUSY`、`TIMEOUT`、`UNREACHABLE` 标记为可重试。

不自动重试，由编排层或用户决定；错误信息不回传宿主路径与凭证。

HTTP 状态映射：401/403→`UNAUTHORIZED`，404/410→`RESOURCE_NOT_FOUND`，408→`TIMEOUT`，429 与 5xx→`UNREACHABLE`，其余 4xx→`INVALID_REQUEST`；响应不是 JSON 对象数组、分页游标类型非法→`UNSUPPORTED_FORMAT`；传输失败按超时或连接失败映射为 `TIMEOUT`/`UNREACHABLE`。错误信息只带路径，不带查询串、请求头与凭证。

## 10. 并发与锁

- 按 `(connectionId, resource)` 持有异步互斥锁；并发抽取同一资源直接返回 `READ_BUSY`，不排队
- `discover` 按 `connectionId` 串行
- 不引入工作区全局锁：批次写在 `.ledger/extractions`，`_staging` 不可见，读方只看到已提交批次
- `cursors.json` 写入走临时文件 + rename，避免半写

## 11. 溯源

- 图新增节点：`Extraction`、`Dataset`、`Diff`
- 边：`Connection → Extraction`、`Extraction → 批次文件`、`Extraction → Dataset`（被选为当前版本时）
- 边：`左输入 → Diff`、`右输入 → Diff`（消费）；`Diff → 结果文件`（产出）；`data.diff` 工具调用 → `Diff`（触发）
- 人工发起的 diff 没有触发调用边，节点标注 `initiatedBy`
- 工具调用仍写 `tool-calls.jsonl`，记录字节数与产物哈希；`manifest.json` 是数据事件的权威记录
- 会话产物与数据集批次严格分离，见 ADR-011 决策六
- Activity 视图按时间合并 `RunRecord`、`Extraction`、`Diff`，只是读取投影，不落统一表（ADR-014）

## 12. 测试

- 假连接器：不联网，验证编排、manifest、锁、错误映射
- 每个连接器的契约测试：`discover`、空结果、带水位增量、认证失败、限流、schema 变化
- 崩溃测试：写入 staging 后杀掉进程，确认数据集不可见、重启后清理
- 一致性测试：同源同水位重跑，`logicalHash` 相同；文件级 `sha256` 允许因 Parquet 元数据不同而不同
- 行序测试：同一批次的不同物理行序得到相同 `logicalHash`；有键按主键排序，无键按全列排序
- 并发测试：两个抽取抢同一资源，一个成功、一个 `READ_BUSY`
- 授权测试：授予、撤销、连接指纹变化后失效
- diff 契约测试：added / removed / changed / unchanged；重复键报 `DUPLICATE_KEY`；`NULL_KEY`、`KEY_MISMATCH`、`MISSING_KEY_COLUMN`、`TYPE_MISMATCH`；keyless 集合 diff；schema 漂移；非规范 Parquet 报 `UNSUPPORTED_FORMAT`
- diff 失败测试：校验失败也写 `DiffRecord`，失败记录不含结果字段
- 保留名测试：输入含 `_change_type` 报 `RESERVED_COLUMN`
- 引用检查测试：被 `DiffRecord` 引用的输入无法清理，解除引用后可按保留策略清理
- 规范化测试：并集列顺序、`schemaDelta` 顺序、`keyColumns` 规范化与计数编码符合 ADR-015 决策四
- diff 确定性：同一对输入与主键重复执行，`logicalHash` 一致；`logicalHash` 黄金样本

## 13. 分阶段

| 阶段 | 内容 | 完成判据 |
| --- | --- | --- |
| P1（已完成） | 类型、存储布局、`BatchSink`、假连接器、查询工作进程、记录级对比、三个工具入口 | 契约测试通过，无真实网络 |
| P2（已完成） | PostgreSQL 与 SQLite 连接器；`db.query` 改为走连接器并删除直连实现 | 真实库上的契约测试通过，行为与现状一致 |
| P3（已完成） | S3 连接器 | 列举、分页、单对象读取、限流处理与静态密钥认证通过 |
| P4（已完成） | HTTP 接口连接器 | 分页、游标、错误映射通过 |
| P5（已完成） | Snowflake REST SQL API：PAT 认证、按 schema 发现、异步轮询、分区下载、宽松类型映射；`Query` 明确不支持 | 发现、分区抽取、202 轮询、认证失败与对象不存在通过模拟 SQL API 的契约测试；原生驱动不进宿主 |
