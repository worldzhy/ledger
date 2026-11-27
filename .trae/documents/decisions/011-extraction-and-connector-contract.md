# 011 数据接入：Extraction 与连接器契约

- 状态：已接受
- 日期：2026-11-23
- 修订：2026-11-28（连接器能力名 `read` 改为 `extract`，与 `ExtractionRequest` / `ExtractionRecord` / ADR-019 决策四的 `extract` run 类型对齐）
- 已确认范围：Extraction 命名、独立实体、分区键、`writeMode` 语义、来源关联、会话产物与数据集边界、授权键、否决理由
- 取代：ADR-007 决策三中的授权键部分
- 相关：ADR-012（控制面与计算面分工）、ADR-013（记录级对比）、ADR-014（事件、聚合与审计记录）、ADR-015（数据集逻辑类型契约）

## 背景

ledger 是通用数据处理平台，需要接入文件（CSV、Parquet）、HTTP 接口、对象存储与数仓。当前只有两个入口：`db.query` 仅支持 SQLite 与 PostgreSQL 的只读查询，`data.fetch` 只做单次 HTTP 请求。两者都没有资源目录、没有水位、没有落地层，无法回答"重跑是否与上次一致"。

本决策把接入拆成两种模式，并为落地型接入定义实体、契约、分区、落地层与会话产物的边界。连接器实现与具体数据源不在本决策范围内。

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
| `Connector` | 类型级实现，声明能力 `discover` / `extract` / `query` |
| `Catalog` | `discover` 的产物：资源清单与 schema |
| `Extraction` | 一次针对单个资源的抽取 |
| `ExtractionRecord` | 抽取的运行记录：批次文件、规范 schema、行数、哈希、水位、`writeMode`、主键、发起者与重试来源 |
| `ExtractionCursor` | `(connection, resource)` 的增量水位 |
| `Dataset` | 按资源的 `writeMode` 投影各批次的数据集视图 |

命名定稿：

- 实体 `Extraction`，记录 `ExtractionRecord`，键 `extractionId`，目录 `extractions/`
- 动作 `extract`，界面文案统一为"抽取批次"
- 不使用 `Sync`、`SyncRun`、`ThinkRun`：`Sync` 与 Rust 的 `Send + Sync` 同名，搜索噪音大；`ThinkRun` 用过程命名实体

`Extraction` 独立于 `RunRecord`：

- 一条抽取可以不包含容器运行（纯取数），一次运行也可以包含多条抽取，两者不是一对一
- `RunRecord` 是执行事件，可归档；`Extraction` 是数据事件，水位与批次必须在运行记录清理后仍然存在
- `ExtractionRecord` 持有 `initiatedBy`、`retryOf`、`runId` 与起止时间（ADR-014）：
  - `agent` 触发时 `sessionId` 与 `toolCallId` 必填
  - `manual` 不强制额外标识
  - `retryOf` 只指向此前的抽取记录
  - `runId` 可选，仅当抽取在容器运行中被触发
- 不允许用空值代替来源：`agent` 触发缺少 `sessionId` 或 `toolCallId` 的抽取不写入记录

## 决策三：不可变落地层与分区

- 路径：`.ledger/extractions/<connectionId>/<resource>/<extractionId>/`
- 分区键：`(connectionId, resource, extractionId)`；`extractionId` 形如 `<UTC 时间戳>-<短哈希>`
- 批次目录只写一次，永不覆盖；失败批次保留 manifest，不产生可查询数据
- 已提交批次不可变；删除前必须确认没有 DiffRecord 引用（ADR-013、ADR-014）
- 写入先落 `_staging/<extractionId>`，成功后原子 rename，避免半成品被读到
- 每个批次记录文件 `sha256`、行数、schema；内容寻址用于去重与一致性校验
- `logicalHash` 行序：有键批次按规范化后的主键列顺序逐列升序；无键批次按规范化后的列名顺序逐列升序，NULL 排在最后（ADR-015）
- `logicalHash` 在批次写入完成后由控制面读取 Parquet 计算；Parquet 写入保持流式，manifest 最后写
- 批次 manifest 固化写入时的 `writeMode`、解析后的 `primaryKey` 与规范 schema；diff 只读批次自身声明，不读连接当前配置
- 提交前校验：键列非空、键唯一、类型符合 ADR-015；违规分别报 `NULL_KEY`、`DUPLICATE_KEY`、`TYPE_MISMATCH`
- `Dataset` 按资源的 `writeMode` 投影批次，不复制数据；查询默认走 `Dataset`，溯源与重放走 `Extraction`
- `writeMode` 由资源声明，v1 只实现两档：
  - `replace`：每批为全量快照，`Dataset` 指向最新成功批次
  - `append`：每批只含新增或变更行，`Dataset` 为全部批次 union
  - `merge`：按主键合并，v1 明确不实现；将来只新增枚举值，不迁移数据
- `primaryKey` 由 `discover` 返回或连接器声明；空数组表示 keyless，只支持集合 diff（ADR-013）
- Catalog 与 cursor 归 `Connection` 所有，存于 `.ledger/connections/<connectionId>/`

不按日期做一级分区：日期是数据属性，可能重复或缺失；`extractionId` 是事件身份，天然唯一。

## 决策四：连接器契约

- 能力：`discover` 返回 `Catalog`；`extract`（协议命令 `Extract`）处理单个资源并返回批次文件与新 cursor；`query` 用于引用型查询，接受单条只读语句与可选按位绑定的参数（对应 `$1`、`$2`…）
- 语义：schema → records → state，三段；state 只在批次成功提交后推进
- 编码：落盘用 Parquet，逻辑类型与规范编码遵循 ADR-015（决策一、决策二、决策四）；连接器在写入前完成类型归一化；内存表示与连接器内部编码由实现 spec 决定
- 幂等：同一 `(connection, resource, cursor)` 重跑产生新的 `extractionId`；源未变化时内容哈希一致，可直接验证
- 连接器不挂载工作区，只在连接器宿主进程内接收配置与已解析的凭证，返回文件与元数据
- 不可信的原生驱动不得加载；不引入第三方连接器运行时（Singer、dlt 等）。第一方连接器宿主是架构组成部分，见 ADR-012 决策三

## 决策五：授权键

- 授权键为 `(connectionId, resource, action)`，`action` 取 `read` 或 `write`
- 取代 ADR-007 决策三的 `(tool, target, category)`：操作类别表达不了"这个连接的这个资源"，也无法把读与写分开授权
- 跨边界与否不是连接授权的维度：连接访问天然在宿主侧发起并到达外部系统；边界是工具的属性，由工具层单独记录
- 永久授权仍写入 `.ledger/policy.json`，可撤销、可审计；目标指纹继续绑定连接配置，DSN 或端点变更后旧授权自动失效
- 引用型与落地型共用同一授权键
- 系统未上线，旧授权不迁移、不兼容，切换实现后重新授权

## 决策六：会话产物与数据集批次的边界

- 引用型产物（`db.query`、`data.fetch`）归会话：`.ledger/sessions/<id>/artifacts/`
- 落地型批次归数据集：`.ledger/extractions/<connectionId>/<resource>/<extractionId>/`
- 同一份数据只存在一个物理位置，其他位置只存 `extractionId` 或路径引用，禁止复制
- 跨会话复用必须显式执行 `extract`，不存在把下载结果隐式提升为数据集的路径
- 会话清理不删除数据集批次；数据集清理不影响已有会话记录

## 候选方案与被否项

| 方案 | 否决理由 |
| --- | --- |
| Airbyte 平台 | 自带调度、状态与目标端语义，会形成第二套水位真相，与 `.ledger` 的运行记录、快照、审计无法一一对应 |
| 容器内直连 | 违反 ADR-002：执行期无网络、业务数据只经宿主接口；审计看不到查询目标 |
| 每个数据源一个工具 | 工具面随数据源线性增长，且每个工具的 schema 每轮都发送给模型 |
| 外部连接器进程（Singer / dlt） | 引入第二套进程生命周期、消息编码、错误映射与水位归属，形成新的信任边界；连接器契约不再封闭 |
| 只保留 `data.fetch` | 无目录、无水位、无重放，无法证明重跑一致 |

## 跨宿主检验

- 连接器在宿主进程执行，与容器引擎无关，Docker 与 Podman 行为一致
- Parquet 可被主流引擎直接读取，不绑定单一引擎
- 凭证依赖平台钥匙串；跨平台时替换 `CredentialStore` 实现，接口不变
- 内测期执行阶段联网不改变本契约：取数仍必须经过宿主工具入口

## 影响

- `ledger-core`：新增 `Extraction`、`ExtractionRecord`、`ExtractionCursor`、`Catalog`、`Dataset` 类型；`ConnectionProfile` 扩展资源与水位归属
- `ledger-tools`：新增连接器注册表；`db.query` 收敛为引用型连接器的一个实现，工具名保留，一次性切换并删除直连实现，不保留并存路径
- 目录：`.ledger/extractions/`、`.ledger/connections/<connectionId>/`
- 溯源图：新增抽取节点；边为 `Connection → Extraction`、`Extraction → 批次文件`、`Extraction → Dataset`（被选为当前版本时）
- 工具面：新增 `data.discover` 与 `data.extract` 两个宿主工具入口
- 引擎选型写入实现 spec，不在本 ADR 范围
