# 011 数据接入：Extraction 与连接器契约

- 状态：已接受
- 日期：2026-11-23
- 取代：ADR-007 决策三中的授权键部分

## 背景

ledger 是通用数据处理平台，需要接入文件（CSV、Parquet）、HTTP 接口、对象存储与数仓。当前只有两个入口：`db.query` 仅支持 SQLite 与 PostgreSQL 的只读查询，`data.fetch` 只做单次 HTTP 请求。两者都没有资源目录、没有水位、没有落地层，无法回答"重跑是否与上次一致"。

本决策把接入拆成两种模式，并为落地型接入定义实体、契约、分区与授权键。连接器实现与具体数据源不在本决策范围内。

## 决策一：双模接入

| 模式 | 语义 | 适用 | 现有入口 |
| --- | --- | --- | --- |
| 引用型（federated） | 不复制数据，查询时直连 | 合规不允许复制、体量过大、要求实时 | `db.query` |
| 落地型（landed） | 抽到本地形成批次，再查询 | 需要重复复算、跨源关联、离线处理 | 本决策新增 |

两种模式共用同一个 `Connection` 与同一套审批、审计、溯源。判定标准不是数据源类型，而是"这份数据是否需要被重复复算"。

## 决策二：实体与命名

| 实体 | 职责 |
| --- | --- |
| `Connection` | 一条数据源连接：类型、端点、`credentialRef`、只读约束 |
| `Connector` | 类型级实现，声明能力 `discover` / `read` / `query` |
| `Catalog` | `discover` 的产物：资源清单与 schema |
| `Extraction` | 一次针对单个资源的抽取 |
| `ExtractionRecord` | 抽取的运行记录：批次文件、schema、行数、哈希、水位 |
| `ExtractionCursor` | `(connection, resource)` 的增量水位 |
| `Dataset` | 指向最近一次成功抽取的投影，供查询使用 |

命名定稿：

- 实体 `Extraction`，记录 `ExtractionRecord`，键 `extractionId`，目录 `extractions/`
- 动作 `extract`，界面文案统一为"抽取批次"
- 不使用 `Sync`、`SyncRun`、`ThinkRun`：`Sync` 与 Rust 的 `Send + Sync` 同名，搜索噪音大；`ThinkRun` 用过程命名实体

`Extraction` 独立于 `RunRecord`：

- 一条抽取可以不包含容器运行（纯取数），一次运行也可以包含多条抽取，两者不是一对一
- `RunRecord` 是执行事件，可归档；`Extraction` 是数据事件，水位与批次必须在运行记录清理后仍然存在
- `ExtractionRecord` 通过 `runId` 与 `sessionId` 关联来源，满足现有"运行记录必须关联来源会话与来源调用"的约束

## 决策三：不可变落地层与分区

- 路径：`.ledger/extractions/<connectionId>/<resource>/<extractionId>/`
- 分区键：`(connectionId, resource, extractionId)`；`extractionId` 形如 `<UTC 时间戳>-<短哈希>`
- 批次目录只写一次，永不覆盖；失败批次保留 manifest，不产生可查询数据
- 写入先落 `_staging/<extractionId>`，成功后原子 rename，避免半成品被读到
- 每个批次记录文件 `sha256`、行数、schema；内容寻址用于去重与一致性校验
- `Dataset` 只是指向最近成功抽取的投影，不复制数据；查询默认走 `Dataset`，溯源与重放走 `Extraction`
- Catalog 与 cursor 归 `Connection` 所有，存于 `.ledger/connections/<connectionId>/`

不按日期做一级分区：日期是数据属性，可能重复或缺失；`extractionId` 是事件身份，天然唯一。

## 决策四：连接器契约

- 能力：`discover` 返回 `Catalog`；`read` 处理单个资源并返回批次文件与新 cursor；`query` 用于引用型查询
- 语义：schema → records → state，三段；state 只在批次成功提交后推进
- 编码：进程内传 Arrow `RecordBatch`，落盘用 Parquet，外部连接器进程用 JSONL 适配（Singer 兼容），由宿主转换为 Parquet
- 幂等：同一 `(connection, resource, cursor)` 重跑产生新的 `extractionId`；源未变化时内容哈希一致，可直接验证
- 连接器不挂载工作区，只在宿主侧接收配置与已解析的凭证，返回文件与元数据
- 依赖：默认路径用 DuckDB 扩展读对象存储与文件、ADBC 驱动读数仓；长尾源以外部进程适配

## 决策五：授权键

- 授权键为 `(connectionId, resource, boundary)`，`boundary` 取 `inContainer` 或 `crossBoundary`
- 取代 ADR-007 决策三的 `(tool, target, category)`：操作类别表达不了"这个连接的这个资源"，也表达不了是否跨容器边界
- 永久授权仍写入 `.ledger/policy.json`，可撤销、可审计；目标指纹继续绑定连接配置，DSN 或端点变更后旧授权自动失效
- 引用型与落地型共用同一授权键
- 系统未上线，旧授权不迁移、不兼容，切换实现后重新授权

## 候选方案与被否项

| 方案 | 否决理由 |
| --- | --- |
| Airbyte 平台 | 自带调度、状态、类型系统与目标端，与 `.ledger` 的运行记录、快照、审计重复；需要常驻服务 |
| 容器内直连 | 违反 ADR-002：执行期无网络、业务数据只经宿主接口；审计看不到查询目标 |
| 每个数据源一个工具 | 工具面随数据源线性增长，且每个工具的 schema 每轮都发送给模型 |
| 只保留 `data.fetch` | 无目录、无水位、无重放，无法证明重跑一致 |

## 跨宿主检验

- 连接器在宿主进程执行，与容器引擎无关，Docker 与 Podman 行为一致
- Parquet 与 Arrow 可被 DuckDB、Arrow 生态直接读取，不绑定单一引擎
- 凭证依赖平台钥匙串；跨平台时替换 `CredentialStore` 实现，接口不变
- 内测期执行阶段联网不改变本契约：取数仍必须经过宿主工具入口

## 影响

- `ledger-core`：新增 `Extraction`、`ExtractionRecord`、`ExtractionCursor`、`Catalog`、`Dataset` 类型；`ConnectionProfile` 扩展资源与水位归属
- `ledger-tools`：新增连接器注册表；`db.query` 收敛为引用型连接器的一个实现，工具名保留
- 目录：`.ledger/extractions/`、`.ledger/connections/<connectionId>/`
- 溯源图：新增抽取节点与 `Dataset → Extraction → Connection` 链路
- 工具面：新增 `discover` 与 `extract` 两个宿主工具入口，具体命名在实现前确认

## 未决事项

- 首版是否需要支持 Singer JSONL 外部连接器进程
- 工具入口命名：`data.discover` / `data.extract`，还是并入统一的 `data.*` 入口
- 批次内的去重与更新语义：先 append-only，还是按主键合并
