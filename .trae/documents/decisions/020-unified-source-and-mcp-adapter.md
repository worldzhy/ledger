# 020 统一数据访问层：Source 抽象与 MCP adapter

- 状态：已接受
- 日期：2026-11-27
- 相关：ADR-007、ADR-011、ADR-012、ADR-015、ADR-019

决策背景：2026-11-27 架构分层讨论。ledger 要对接的外部系统远不止 Snowflake——数据库、本地文件、以及未来大量自带 MCP server 的平台（Slack、GitHub、Notion、Zendesk）。把 MCP 当作 Snowflake connector 的内部分支是错误的层次坍缩；正确的做法是把「接入外部系统」抽象成统一一层，MCP 只是该层的一种通用实现。

## 背景

外部系统千差万别，但剥掉表象只回答三个问题：怎么连上它（凭证与 endpoint）、它能提供什么（能力目录）、怎么调用它（读数据、写数据、执行动作）。当前实现中，第一方 connector（PostgreSQL、SQLite、S3、HTTP、Snowflake）已经按统一 `Connector` trait 实现了前两个问题的答案；缺的是：

1. 没有覆盖「执行动作」的方法（发消息、建 issue 这类一次性操作）；
2. 没有任何途径复用平台自带的 MCP server，只能为每个数据源手写 native 接入。

MCP 恰好是这三个问题的通用答案：server 自带能力目录、自带调用方式、自带认证。因此 MCP 不是「一种特殊的数据源」，而是外部系统的一种**通用接入协议**，与 SQL 之于数据库同级。

## 决策一：Source 是唯一抽象，MCP 只是它的一种实现

统一数据访问层对外暴露单一抽象（在当前实现中即 `Connector` trait，以下统称 Source）：

```
trait Source {
    fn catalog() -> Catalog              // 能力目录
    fn read(resource) -> Parquet Batch  // 落地型抽取
    fn query(sql) -> Result             // 引用型只读查询
    fn write_back(plan) -> Outcome      // 生产回写
    fn call_tool(name, args) -> Result  // 动作型一次性调用
}
```

- agent 只看到统一的 Source 接口，不感知后端是直连驱动还是 MCP 协议。
- 「这个数据从哪来」是连接配置的属性，不是 agent 要操心的事——接口不暴露后端选择，从类型上保证 agent 不可能写出「用直连还是 MCP」的分支。
- `call_tool` 是本次新增的方法：覆盖动作型场景（不落地、不可复算、一次性结果直接返回调用方）。第一方 Source 默认拒绝（fail-closed），由 MCP adapter 实现。

## 决策二：后端选择是连接级（per-connection）

每个 Connection 声明自己的后端：

```
enum Backend {
    Native,
    Mcp { url: String },
}
```

- 一个 Snowflake 连接要么整体走 `Native`（ledger 自写 REST API 接入），要么整体走 `Mcp`（Snowflake 托管 MCP server）。
- 不在 per-resource 或 per-action 层面混合：同一份数据不允许存在两个抽取真相（沿用 ADR-011 决策六「同一份数据只存在一个物理位置」）。
- 「读写某个数据源时可以调用 MCP 方法、也可以调用 ledger 自写方法」这句话的准确实现是：**后端在连接建立时选定，该连接上所有 read/query/write_back 都走同一条路**；切换后端 = 新建或改写连接配置。

## 决策三：McpSource 自动识别 server 类型，分两路

同一个 `McpSource` 实现，根据它连接的 server 实际暴露的 tools 自动分流，调用方不感知：

| server 类型 | 例子 | 路径 |
| --- | --- | --- |
| 数据型 | Snowflake MCP（`sql_exec_tool`） | `callTool` 返回的行集 → 转为 Parquet 批次 → 走 ledger 落地管道（read/query/write_back） |
| 动作型 | Slack MCP（`post_message`）、GitHub MCP（`create_issue`） | 结果一次性返回 agent，不落地、不建 Dataset |

- 数据型 server 的行集**仍然落地为 Parquet**：可复算、可 diff、有内容哈希，与 native 抽取同等待遇（ADR-011 决策三）。MCP 行集在 connector 内部立即转换编码，对外 wire protocol 不变。
- 动作型 server 的响应是一次性的：进会话产物目录（`.ledger/sessions/<id>/artifacts/`），不进数据集批次。
- server 类型不要求人工标注：McpSource 从 `list_tools` 返回的工具语义推断（返回行集的走数据型，其余走动作型）。推断结果记入连接审计，便于追溯。

## 决策四：所有外部调用统一审批与审计，MCP 不例外

- 不管是 native 的 PostgreSQL 查询，还是 MCP 的 Slack 发消息，都经过同一套审批卡片（做什么、对谁做、影响范围、能否撤销，ADR-004）与同一条 `tool-calls.jsonl` 审计（ADR-007）。
- 「经过 MCP」不构成绕过审批的理由。动作型工具的首次调用默认逐次确认；永久授权沿用 `(connectionId, resource, action)` 键（ADR-011 决策五）。
- 写路径（数据型 server 的 write_back）显式放开：连接配置标注可写，审批卡片展示「写权限已放开」；discover/read 始终只读，只读是 Source 行为而非连接属性——与 ADR-019 决策三「写放开按 run 类型」一致。

## 决策五：Snowflake 作为 McpSource 的首个实例

- Snowflake 连接的 `Backend::Mcp` 指向 Snowflake 托管 MCP server 的 URL，OAuth 凭证存系统钥匙串；既有 PAT 凭证保留给 `Backend::Native` 使用。两笔凭证通过 `credentialRef` 引用，不新增凭证通道。
- 范围说明（2026-11-27 复核补充）：本期 Bearer 头承载静态 access token，OAuth 刷新轮换（refresh token → 新 access token）不在本决策范围；token 过期后需人工更新钥匙串。
- MCP 路走不通时（endpoint 不可达、OAuth 失效、错误码不可映射）直接失败，不回退到 Native。同一次 run 内不允许存在两种编码真相（ADR-011 决策六），半自动回退引入的凭证混乱与半路切换成本高于显式重试。Native 路径保留为独立连接类型的实现（用户显式选择），不再承担"MCP 的兜底"角色。
- read 的类型归一化方式随后端变化：Native 路径用 `TO_VARCHAR` + 字符串重解析；MCP 路径直接消费结构化 JSON 标量映射到 ADR-015 规范类型。落地层（Parquet、schema_hash、logicalHash、staging）两后端共用。

## 与 ADR-011 被否项的对话

ADR-011 否决了「外部连接器运行时（Singer / dlt）」，理由是「引入第二套进程生命周期、消息编码、错误映射与水位归属，形成新的信任边界；连接器契约不再封闭」。本决策不违反该否决精神：

| 被否项的担忧 | 本决策的实际情况 |
| --- | --- |
| 第二套进程生命周期 | MCP 是平台托管的 HTTPS 端点；ledger 不拉起任何外部进程，connector-host 仍是唯一连接器进程。 |
| 消息编码成为第二套真相 | MCP 行集在 connector-host 内立即转为 Parquet 编码；对外 wire protocol（`ledger-connector-protocol`）不变。 |
| 错误映射分裂 | MCP 返回的错误由 connector-host 统一映射为 `ConnectorError`（共享 `ErrorCode`），控制面感知不到 MCP 错误形态。 |
| 水位归属漂移 | 数据型抽取的 cursor 仍由 ledger 在批次提交后推进；MCP 不持久化任何抽取状态。 |

被否的是「用外部运行时**替代**连接器契约」；本决策是 Source 抽象的一种**实现**，契约（catalog/read/query/write_back/call_tool、授权键、Parquet 落地）保持封闭。

## 被否方案

| 方案 | 否决理由 |
| --- | --- |
| 把 MCP 塞进 Connector trait 作为每个 connector 的内部分支 | 每个数据源各自实现一遍 MCP 客户端，重复建设且未来接新平台时仍要每个写一遍；MCP 沦为 Snowflake 专用胶水。 |
| MCP 与 native 对等双写、各管各的抽取记录 | 同一 `(connection, resource)` 出现两套抽取真相，违反 ADR-011 决策六。 |
| agent 工具面直接暴露「用 MCP 还是 native」开关 | 让 agent 操心传输细节，且同一连接两种后端会产生两份数据真相；后端选择必须在连接配置层收敛。 |
| 为 MCP 单独开一个新进程 / 新 host | connector-host 本就是宿主侧连接器进程，加一个 MCP client 模块符合其定位；新进程引入第二套生命周期，正是 ADR-011 想避免的。 |
| 动作型 MCP 工具免审批 | 发消息、建 issue 同样是不可逆外部操作；免审批等于开了一个无审计的出站通道。 |

## 跨宿主检验

- MCP client 是纯 HTTPS JSON-RPC，与容器引擎（Docker / Podman）无关，跨引擎成立。
- 凭证依赖系统钥匙串；OAuth 刷新失败时回退对应连接的 Native 后端（若存在），路径封闭。
- 远程化时（ADR-012）：connector-host 整体搬到远端执行器，MCP client 随之一并搬迁，契约不变。
- 新增数据源的成本收敛为「写一个 Source 实现」或「配一个 MCP 连接」，不再为每个平台手写传输胶水。

## 影响

- `Connector` trait 新增 `call_tool` 方法（默认 fail-closed 返回 `UnsupportedType`）。
- 新增 `McpSource` 实现（connector-host 内公共模块）：HTTPS JSON-RPC client、list_tools 语义推断、数据型行集转 Parquet、动作型结果透传。
- `Connection` 类型新增 `backend` 字段（`Native` / `Mcp { url }`）；由 `ledger-core` 定义，TS 与 JSON Schema 同步生成。
- Snowflake connector 的取行实现按 Backend 分叉（MCP / Native），对外接口不变；MCP 路径删除 `TO_VARCHAR + convert` 双重转换。
- 审批卡片对放开写的连接增加「写权限已放开」提示；动作型工具首次调用逐次审批。
- 无数据迁移：系统未上线，`.ledger` 目录结构不变。
- ADR-011 被否项表补充本决策作为「受控引入通用外部接入协议」的先例，不改动原否决结论。
- 前置依赖：backlog 第 9 项（read/query sink 统一重构）已完成，RowStream 可直接复用于 McpSource 的数据型行集落地。
