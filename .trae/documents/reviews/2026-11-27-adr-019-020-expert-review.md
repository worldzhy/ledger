# 专家评审：ADR-019 与 ADR-020（2026-11-27）

- 范围：[019-write-back-plan.md](../decisions/019-write-back-plan.md)、[020-unified-source-and-mcp-adapter.md](../decisions/020-unified-source-and-mcp-adapter.md)
- 基线：`dev` 分支 `766e75d`，工作树干净
- 方法：只对两个 ADR 及其已落地实现做一致性核对，每条结论落到代码位置；未修改任何源码
- 前序：[architecture-review-round-2.md](./2026-11-26-architecture-review-round-2.md)（本轮不重复其 D1–D6）

## 一、总体判断

两个 ADR 的架构方向已被代码验证为可落地：类型层、wire 层、connector-host 三层骨架均已就位，ADR-020 的关键决策（transport 路由在 dispatch 层、MCP 行集落地 Parquet、动作型 fail-closed）实现与文档一致。

本轮发现 **0 个 P1、3 个 P2、4 个 P3**。P2 的共同主题：两个 ADR 的「影响」一节都把「控制面编排（任务执行时的回写链路、两道闸门、常驻结果块）」列为待办，但 ADR-019 决策三所依赖的「run 类型」概念在代码中并不存在——凭证放开的判定目前是用 `Connection.read_only` 这个 ADR 已否决的属性承载的。

## 二、ADR-019 逐条核对

### 已落地（定论，有代码证据）

| 决策 | 证据 |
| --- | --- |
| 决策一：逻辑计划方言无关 | [types.rs#L363](../decisions/019-write-back-plan.md) `WriteBackPlan` 只含 `connection_id / target_table / operation / match_keys / column_map`，无任何方言细节 |
| 决策一补：任务与回写严格绑定 | [types.rs#L421](../decisions/019-write-back-plan.md) `TaskAnalysisSpec.write_back_plan: Option<WriteBackPlan>`，注释明确 `None` 纯分析、`Some` 目标冻结 |
| 决策二：小批次事务回滚 | postgres.rs#L433 `database.begin()` → 逐行 UPDATE → `tx.commit()` |
| 决策二：before-image 分档 | protocol.rs `WriteBackRequest.snapshot_dir` 为 `Option`；SQLite 侧真实写出 `before.parquet`（sqlite.rs#L341-L412） |
| 决策四：dry-run 不变异 | 两连接器均在 `mode == DryRun` 时只做 COUNT 即返回（postgres.rs#L424） |

### P2-1 「run 类型」不存在，写放开判定落空

证据：

- ADR-019 决策三原文：「仅 `write-back` 类型的 run：控制平面才下发允许写的指令」「connector-host 不感知当前是否回写阶段」。
- 代码事实：`RunRequest`/`RunRecord` 均无 run 类型字段（[types.rs#L452](../decisions/019-write-back-plan.md) RunRequest 仅含 workspace/command 等）；connector-host 侧的写放开实际由 `Connection.read_only` 承载——postgres.rs#L618 `connect()` 检查 `connection.read_only`，而 write_back 走另一条 `connect_writable()`，绕过该检查。
- 这正是 ADR-019「被否方案」表里否决的「读写拆分两套凭证属性」的变体：被否决的是「拆成两套 Connection」，但当前实现把写权限挂在了单套 Connection 的 `read_only: false` 上，语义上仍是凭证属性，与决策三的「run 类型属性」矛盾。

影响：一个被标记 `read_only: false` 的连接，其 query/extract 路径没有任何地方再校验 read_only 之外的状态——postgres 的 `connect()` 会拒绝 `read_only: false` 的连接做只读查询（L618-L619 直接报错），于是「该连接能不能查询」与「该连接能不能回写」被同一个布尔值绑死：用户为了回写把连接设成可写，只读查询立刻不可用。run 类型放开（query/extract 只读、write-back 才放开）解决的正是这个绑死。

置信度：定论（`read_only` 检查点与 run 类型缺席均有直接证据）。

### P2-2 PostgreSQL before-image 快照是空壳

证据：postgres.rs#L415-L419——`snapshot_query.fetch_all` 的结果被 `let _ =` 丢弃，只返回一个必然存在的 `before.parquet` 路径字符串；注释自认「left for a follow-up milestone」。对比 SQLite 侧（sqlite.rs#L357-L408）真实逐行写出 Parquet。

影响：ADR-019 决策二承诺「大批次：dry-run 阶段生成 before-image 快照，分批执行，出错按快照回滚」。当前 PostgreSQL 的 `before_image_path` 指向一个从未写出的文件，回滚路径在 PostgreSQL 上是断的。这不是文档问题，是决策承诺与实现的落差。

置信度：定论。

### P2-3 两道闸门在控制面完全未落地

证据：全仓 grep `ledger-tools`/`ledger-data`/`src-tauri` 无任何 write_back 调用方；前端仅生成类型与 review-panel 一处注释提及，无审批卡片常驻预检结果块；`ledger-app/src/run.rs` 无预检编排。

影响：ADR-019 决策四的「dry-run → 审批 → 执行前重跑 dry-run → N≠M 阻断 → 对账」五步链路，目前只有第 1 步（dry-run）在 connector-host 可执行，其余四步无代码承载。这决定了 P2-1 不是孤立问题：run 类型、重跑 dry-run、N/M 比对、常驻结果块、对账接线是同一条未建的控制面链路。

置信度：定论。

## 三、ADR-020 逐条核对

### 已落地（定论）

| 决策 | 证据 |
| --- | --- |
| 决策一：Source 统一抽象 + call_tool fail-closed | connector.rs#L323 默认实现返回 `UnsupportedType` |
| 决策二：per-connection transport | dispatch.rs#L231 `transport_connector`：Mcp 一律走 McpSource，不按 kind 分流；注释与 ADR 一致 |
| 决策三：数据型行集落地 Parquet | mcp.rs#L139-L149 复用 `RowStream`/`BatchSink`；`extract_rows` 两种 content 形状 |
| 决策三：server 类型推断 fail-closed | mcp.rs#L235 `tool_kind`：name 与 description 同时命中才判 Data，否则 Action；单测覆盖 5 个反例 |
| 决策三：推断结果持久化 | ResourceKind::McpAction（types.rs#L265），catalog 落盘而非仅进程内存 |
| 决策五：Native 不兜底 | commit `766e75d` 已按评审删除「OAuth 失效回退 Native」表述；`transport_connector` 无任何回退分支 |

### P3-1 transport_connector 的健康检查口径

dispatch.rs#L239 对 MCP 连接硬编码返回 `McpSource`，但 `HealthResponse.connection_kinds` 报的是注册表里的 kind 列表（含 Snowflake、Postgres 等）。一个 Snowflake-MCP 连接做连接测试时，控制面若按 kind 路由健康检查会查到 Snowflake connector，与实际服务它的 McpSource 不是同一条路径。当前影响小（连接测试走 Discover，最终也会经 `transport_connector`），但健康检查语义与路由语义分离，属于易踩的坑。

置信度：定论（代码路径明确）；是否构成缺陷取决于连接测试的实际调用方式，建议项。

### P3-2 call_tool 无审批/接线

与 ADR-020 决策四「动作型工具首次调用逐次审批」对照：wire 层 `Request::CallTool` 与 dispatch 已就位，但控制面（`ledger-tools` 工具注册、审批卡片、`tool-calls.jsonl` 审计）无调用方。属于与 P2-3 同批的控制面待办，不单独立项。

### P3-3 MCP 凭证注释与实现

mcp.rs#L549-L551 只支持 `Authorization: Bearer` 头，ADR-020 决策五提到「OAuth 凭证存系统钥匙串」。Bearer 形态可以承载 OAuth access token，但 OAuth 刷新（refresh token → 新 access token 的轮换）在 connector-host 内无任何实现。当前未上线、无真实 MCP server 对接，不构成阻断；但决策五把「OAuth」与「凭证存钥匙串」并列时，容易让人以为刷新已覆盖。

置信度：推测（未见刷新代码，但无法排除未来在控制面补）；建议在 ADR-020 决策五加一句范围说明。

## 四、需要拍板的决策点

| 编号 | 决策 | 选项 | 影响面 |
| --- | --- | --- | --- |
| D1 | run 类型如何建模 | A. `RunRequest` 新增 `kind: Analysis / WriteBack`，控制面按 kind 决定是否下发 `WriteBack` 指令，`Connection.read_only` 退化为「只读连接拒绝一切写」的硬护栏；B. 维持 `read_only` 布尔，把「回写型连接」文档化为 read_only=false 的合法用途 | A 兑现 ADR-019 决策三，接口新增字段；B 零改动但与被否方案语义重叠 |
| D2 | PostgreSQL before-image 断链 | A. 补齐 Parquet 写出（对齐 SQLite）；B. 本期 PostgreSQL 回写只支持小批次事务档，before-image 明确仅 SQLite/大批次路径，ADR-019 影响节补一句范围 | A 兑现决策二全部承诺；B 收缩承诺面 |
| D3 | 两道闸门控制面链路排期 | A. 作为下一个里程碑独立做（dry-run 编排、N/M 阻断、常驻结果块、对账接线）；B. 先把 connector-host 能力冻结，控制面链路并入「回写型任务」整体规格再动 | A 让现有半成品可被使用；B 避免半成品状态暴露给前端 |

## 五、置信度汇总

- P2-1、P2-2、P2-3：定论（直接代码证据）。
- P3-1：定论；是否列为缺陷：建议。
- P3-2：定论（无调用方）；归并到 P2-3。
- P3-3：推测；建议文档措辞订正。
- 「两道闸门何时排期」：不在本评审裁决范围，见 D3。
