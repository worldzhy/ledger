# 020 Snowflake 连接器取行后端：首选官方 MCP，自研路径降级为 fallback

- 状态：已接受
- 日期：2026-11-27
- 相关：ADR-007、ADR-011、ADR-012、ADR-015、ADR-019
- 决策背景：2026-11-27 架构分层讨论。未来 agent 要对接的外部应用（Slack、GitHub、Notion、Zendesk 等）基本都已提供 MCP server，传输实现不再值得自研。Snowflake 是这批平台中第一个已有正式 MCP server 的数据仓库。

## 背景

当前 Snowflake 连接器的**已实现能力**只有 discover（列目录 + 主键发现）和 read（整表快照抽取为 Parquet）。query 与 write_back 在 trait 中存在但 Snowflake 实现返回 `InvalidRequest` / `UnsupportedType`，属于未交付能力（见 [snowflake.rs](../../crates/ledger-connector-host/src/connectors/snowflake.rs) 与 [connector.rs](../../crates/ledger-connector-host/src/connector.rs)）。

已实现的自研取行路径是：REST SQL API + PAT 认证、202 异步语句轮询、按分区下载、`TO_VARCHAR` 统一取值 + `convert()` 按 schema 重解析、类型降级与整表跳过规则。这套取行实现（传输与认证胶水）在 connector 内部与落地层（Parquet 批次、schema_hash、logicalHash、staging 半成品处理）耦合在同一个 `read` 方法里。

Snowflake 官方已提供托管 MCP server（`sql_exec_tool`），能执行 SQL 并返回行集；读默认 `read_only: true`，写需显式放开。官方 server 承担了"认证、异步轮询、分页、类型映射"这些传输职责，责任归 Snowflake。

本决策只动取行后端的选择与未交付能力的实现路径，不动 ledger 已建立的任何治理契约。

## 决策一：取行后端可插拔，MCP 为默认（仅限已实现的 read / discover）

Snowflake connector 内部拆为两层：

```
discover / read（已实现，后端可切换）
   └── 取行 transport：
         ├── McpTransport    ← 默认
         └── NativeTransport  ← fallback

query / write_back（未交付，实现时首选 MCP）
```

- 切换粒度：per-connection 配置 `snowflakeBackend: mcp | native`，默认 `mcp`。
- MCP client 内置进 connector-host 进程，作为 Snowflake connector 的一个 transport 实现；不新增进程、不新增生命周期。
- **endpoint 与凭证归属**：MCP server 的 URL 是独立端点（Snowflake 托管 MCP 的地址），认证走 OAuth（非 PAT）。一个 Snowflake 连接同时持有两笔凭证——既有 PAT（native transport 用）与 OAuth token（MCP transport 用），都存系统钥匙串，通过 `credentialRef` 引用；MCP endpoint 作为连接配置的一部分持久化，不嵌入 endpoint 字段。切换 transport 时只取对应那笔凭证，另一笔惰性可用。

## 决策二：四个能力的 MCP 覆盖范围，区分"已实现"与"未交付"

| 能力 | 当前状态 | MCP 覆盖 | 说明 |
| --- | --- | --- | --- |
| discover | 已实现（自研 INFORMATION_SCHEMA 查询） | 是 | 改用 `sql_exec_tool` 跑 `INFORMATION_SCHEMA`。Snowflake 自己的 MCP 对其 schema 认知最准，同时把自研 INFORMATION_SCHEMA 查询与 `column_type()` 映射逻辑一并省掉——MCP 返回的 schema 元数据直接转 ADR-015 规范类型，不再走 `TO_VARCHAR`。 |
| read（抽取） | 已实现 | 是 | `sql_exec_tool` 执行抽取 SQL，行集写入共用 Parquet 落地管道。**类型归一化方式变更**：自研路径用 `TO_VARCHAR(col)` 转字符串再 `convert()` 重解析；MCP 返回结构化 JSON 值，直接消费 JSON 标量（number/string/bool）映射到 `LogicalType`，`TO_VARCHAR + convert` 双重转换在 MCP transport 内删除。落地层（Parquet、schema_hash、logicalHash、staging）不变。 |
| query | **未交付**（返回 InvalidRequest） | 是（实现时首选） | 这是新能力，不是后端切换。Snowflake 在 ledger 里原本定位为纯落地源（discover + read），query 是引用型入口。是否值得让 Snowflake 具备 query 能力，本决策倾向"实现时首选 MCP"，但具体是否交付该能力本身由后续拍板，不在本 ADR 范围。 |
| write_back | **未交付**（trait 默认拒绝） | 是（实现时首选） | 见决策三。同样是新能力，不是后端切换。 |

## 决策三：写路径显式放开 read_only，与 ADR-019 的"按 run 类型放开"调和

**冲突点**：当前 Snowflake connector 的 discover 与 read 开头都调 `require_read_only(connection)`，强制连接必须 `read_only: true`（[snowflake.rs](../../crates/ledger-connector-host/src/connectors/snowflake.rs)）。而 ADR-019 决策三规定"写放开是 run 类型属性，不是连接属性"——普通 read/query run 只读，仅 write-back run 才下发写指令。

**调和结论**：连接的 `read_only` 字段语义收窄——它不再代表"该连接永远只读"，而是：

- `read_only: true`（默认）：该连接的 discover / read 始终只读，write_back 被拒绝。
- `read_only: false`：该连接被声明为"可回写连接"，discover / read **仍然只读**（由 connector 内部强制，不依赖连接字段），仅 write-back run 由控制平面下发写指令。

即：**discover / read 的只读是 connector 行为，与连接配置无关；连接的 `read_only: false` 只起"允许发起 write-back run"的声明作用。** 这与 ADR-019 决策三"写放开的判定完全在控制平面"一致。

- 该配置纳入审批卡片展示（"此连接已放开写权限"），否则 MCP server 默认 `read_only: true` 会拒绝 INSERT/UPDATE，agent 会误判为连接器故障。
- **MCP 只替换执行通道，不替换治理契约。** 以下东西仍由 ledger 侧完成，MCP 不承担：
  - 审批卡片：做什么、对谁做、影响范围、能否撤销（ADR-004）；
  - DryRun 拍 before-image 快照、执行后对比 `affected_rows` vs `written_rows` 防漂移（ADR-019 决策四）；
  - 外发字段脱敏样本展示（ADR-008）；
  - `tool-calls.jsonl` 审计落盘（ADR-007）。
- 逻辑计划仍在 ledger 侧组装（`WriteBackPlan`：match_keys、column_map、DryRun/Execute 模式），最终翻译为 SQL 交给 `sql_exec_tool` 执行。契约（write_back 的 DryRun/Execute 语义、行差对账）一行不动，只换运输。

## 决策四：自研 NativeTransport 降级为 fallback，不再对等主推

- 触发条件：MCP endpoint 不可达、OAuth 失效、`sql_exec_tool` 返回 ledger 无法映射的错误码，且重试预算耗尽。
- 切换语义：fallback 发生在单次 run 内，控制面在响应里标注 `backend: native`，审计记录照落。
- **cursor 语义澄清**：当前 read 对 Replace 资源不应用 cursor（整表快照），Snowflake connector 尚未实现增量抽取（`ReadOutcome::default()`）。"cursor 不因 transport 切换而失效"这条目前是空谈，改为：未来引入增量抽取时，cursor 是 ledger 侧维护的 opaque 值，与取行通道无关；当下不承诺任何 cursor 行为。
- 不再为 NativeTransport 新增功能；它只维持"能跑通既有 discover + read"的最小可用面。未来 Snowflake MCP 稳定后，NativeTransport 的去留单独拍板。

## 与 ADR-011 被否项的对话

ADR-011 否决了"外部连接器运行时（Singer / dlt）"，理由是"引入第二套进程生命周期、消息编码、错误映射与水位归属，形成新的信任边界；连接器契约不再封闭"。本决策不违反该否决精神：

| 被否项的担忧 | 本决策的实际情况 |
| --- | --- |
| 第二套进程生命周期 | MCP 是 Snowflake 托管的 HTTPS 端点；ledger 不拉起任何外部进程，connector-host 仍是唯一连接器进程。 |
| 消息编码成为第二套真相 | MCP 行集在 connector-host 内立即转为 ledger 的 Parquet 编码；对外 wire protocol（`ledger-connector-protocol`）不变。 |
| 错误映射分裂 | MCP 返回的错误由 connector-host 统一映射为 `ConnectorError`（共享 `ErrorCode`），控制面感知不到 MCP 的错误形态。 |
| 水位归属漂移 | 当下 Snowflake 无增量抽取；未来引入时 cursor 仍由 ledger 在批次提交后推进，MCP 不持久化任何抽取状态。 |

被否的是"用外部运行时**替代** connector 契约"；本决策是 connector **内部**委托取行，契约（discover / read 接口、授权键 `(connectionId, resource, action)`、Parquet 落地、logicalHash）保持封闭不变。

## 被否方案

| 方案 | 否决理由 |
| --- | --- |
| 用 MCP server 整体替换 Snowflake connector 实体 | MCP 返回一次性消息行集，给不出落地层、内容哈希、staging 半成品处理；数据可重放承诺（ADR-011 决策三）会坍塌。 |
| MCP 与自研对等双写、各管各的抽取记录 | 同一 `(connection, resource)` 出现两套抽取真相，违反"同一份数据只存在一个物理位置"（ADR-011 决策六）。 |
| 只切 read，write_back 留在自研 | write_back 本就未交付，不存在"留在自研"的现成路径；实现时首选 MCP，避免一开始就铺两套写路径让 DryRun/Execute 行差对账逻辑分叉。 |
| 为 MCP 单独开一个新进程 / 新 host | connector-host 本就是宿主侧连接器进程，加一个 HTTPS JSON-RPC transport 符合其定位；新进程会引入第二套生命周期，正是 ADR-011 想避免的。 |
| 把 MCP 的 endpoint 塞进既有 `Connection.endpoint` | 既有 endpoint 是 Snowflake 账号 URL（native transport 用）；MCP endpoint 是独立地址，混用会让 native transport 失效。应作为连接配置的独立字段持久化。 |

## 跨宿主检验

- MCP client 是纯 HTTPS JSON-RPC，与容器引擎（Docker / Podman）无关，跨引擎成立。
- 凭证依赖系统钥匙串；OAuth 刷新失败时回退 NativeTransport，路径封闭。
- 远程化时（ADR-012）：把 connector-host 整体搬到远端执行器，MCP transport 随之一并搬迁，契约不变。
- 其他平台（PostgreSQL、S3、SQLite、HTTP）不受影响：本决策只对 `ConnectionKind::Snowflake` 生效。

## 影响

- `crates/ledger-connector-host/src/connectors/snowflake.rs`：取行实现拆为 `McpTransport` / `NativeTransport` 两个内部实现，对外 `Connector` trait 接口不变；MCP transport 删除 `TO_VARCHAR + convert` 双重转换，直接消费 MCP 返回的 JSON 标量。
- `Connection` 类型新增两个可选字段：`snowflake_backend`（默认 `mcp`）与 `mcp_endpoint`（MCP server 地址）；由 `ledger-core` 定义，TS 与 JSON Schema 同步生成。
- MCP 的 OAuth token 与既有 PAT 凭证并存于钥匙串，通过 `credentialRef` 引用，不新增凭证通道。
- 审批卡片对放开写的 Snowflake 连接（`read_only: false`）增加"写权限已放开"提示。
- `require_read_only(connection)` 校验改造：discover / read 不再依赖连接字段判断只读，改为 connector 行为层面的强制只读。
- 无数据迁移：系统未上线，`.ledger` 目录结构不变。
- ADR-011 的被否项表补充本决策作为"受控引入外部取行后端"的先例，不改动原否决结论。
- 前置依赖：backlog 第 9 项（read/query sink 统一重构）完成后再动本 ADR 的实现，避免在旧管道上叠加 MCP transport 后再回头重构。
