# 专家复核：ADR-019 与 ADR-020（2026-11-27，第 2 轮）

- 范围：[019-write-back-plan.md](../decisions/019-write-back-plan.md)、[020-unified-source-and-mcp-adapter.md](../decisions/020-unified-source-and-mcp-adapter.md)
- 基线：`dev` 分支 `f5e14f5`（本地领先 `origin/dev` 4 个提交：`53739ba`、`bd3bfc2`、`f5e14f5`，外加 `0423a2d`），工作树干净
- 方法：对上一轮 [专家评审](./2026-11-27-adr-019-020-expert-review.md) 的全部结论逐条重新读码复核（不凭上轮记忆复述），未修改任何源码
- 验证：`cargo test -p ledger-connector-protocol`（9 全绿）、`-p ledger-core`（25 全绿）、`-p ledger-connector-host`（38 + 11 + 8 + 4 + 5 全绿，postgres/snowflake 共 3 个 Docker 测试按惯例 ignore）

## 一、总体判断

上一轮的 D1、D2 两个决策点已在 `53739ba` + `bd3bfc2` 落地并验证为正确实现：`Connection.read_only` 已彻底删除，写放开改为 `RunKind::Analysis / WriteBack` 戳记，connector-host 在 dispatch 层 fail-closed；PostgreSQL before-image 已从空壳改为真实逐行 Parquet 写出。上一轮 P3-2（call_tool 无审批/接线）也已在 `0423a2d` 之前由 `data.call` 工具完整落地。

本轮**复核后剩余 0 个 P1、1 个 P2（即 D3 控制面链路，已被用户拍板暂缓）、1 个 P3、1 个 P3 建议项**。两个 ADR 的「已落地」与「待办」边界现在与代码事实一致。

## 二、上轮结论逐条复核

### P2-1「run 类型」不存在 —— 已收口（定论）

| 上轮事实 | 当前证据 |
| --- | --- |
| `Connection.read_only` 承载写放开，绑死「能不能查询」与「能不能回写」 | 已删除：[types.rs#L314](../decisions/019-write-back-plan.md) `Connection` 结构体不再含 `read_only`，注释明确「连接不携带读写能力」 |
| `RunRequest`/`RunRecord` 无 run 类型 | `RunKind` 枚举已定义（Analysis/WriteBack，`#[default] Analysis`），`WriteBackRequest.run_kind: RunKind` 为必填字段、无 `#[serde(default)]`，忘戳记即解码失败而非 fail-open（[protocol.rs#L95](../decisions/019-write-back-plan.md)） |
| postgres `connect()` 拒绝 `read_only: false` 连接做只读查询 | 已解开：[postgres.rs#L668-L695](../decisions/019-write-back-plan.md) `connect()` 不再检查任何连接属性，所有只读 run 一律 `SET default_transaction_read_only = on`；[sqlite.rs#L639](../decisions/019-write-back-plan.md) 同理 `.read_only(true)` |
| 被否决的「读写拆分两套凭证属性」变体 | dispatch 层 fail-closed：[dispatch.rs#L88-L93](../decisions/019-write-back-plan.md) 非 `WriteBack` 戳记的请求直接拒绝，写放开判定完全在控制平面下发的戳记上，与 ADR-019 决策三原文逐字对应 |

命名复核：`WriteBackRunType → RunKind` 的重命名（`bd3bfc2`）正确——ADR-019 决策三原文的概念是「run 类型」，而 `schemas/RunKind.json` 已存在且与既有 `RunKind` 类型体系（`RunKind` 枚举在 ADR 语境中即 run 种类）对齐，避免了 `WriteBackRunType` 这一跨层错开命名。TS 侧 `RunKind.ts` 已生成，`export-types.rs` 导出表同步更新。

### P2-2 PostgreSQL before-image 空壳 —— 已收口（定论）

- 上轮「`snapshot_query.fetch_all` 结果被 `let _ =` 丢弃」已修复：[postgres.rs#L337 snapshot_pg_rows](../decisions/019-write-back-plan.md) 逐行流式写入 `BatchSink`，schema 由首行声明（`schema_of_row`），列解码复用 query 路径的同一套 `decode` + ADR-015 逻辑类型映射（[postgres.rs#L757](../decisions/019-write-back-plan.md)）。
- dry-run 分支现在真实产出 `before.parquet`（[postgres.rs#L468-L480](../decisions/019-write-back-plan.md)），与 SQLite 侧（sqlite.rs#L357-L408）对齐。ADR-019 决策二「大批次 dry-run 生成 before-image」承诺在 PostgreSQL 上兑现。

### P2-3 两道闸门控制面链路 —— 仍然成立（定论），即 D3

- 全仓复核：`crates/ledger-tools`、`crates/ledger-data`、`src-tauri` 中仍无任何 `write_back` 调用方（唯一命中是 [run.rs#L416](../decisions/019-write-back-plan.md) 的 `write_back_plan: None` 默认构造）；前端无审批卡片常驻预检结果块；`ledger-app/src/run.rs` 无预检编排。
- 这是上轮 D3 的客观状态，不属于本轮新发现。**D3 已在 2026-11-27 由用户拍板：控制面链路暂缓（connector-host 能力冻结为半成品，不暴露给前端）**。按此拍板，本条从「待修复缺陷」转为「已排期待办」，不再列为 P2 缺陷。
- 附注：wire 层 `WriteBackRequest` 已就绪（dry-run/execute 两模式、`run_kind` 戳记、snapshot_dir、影响行数返回），控制面接线时无需再改协议。

### P3-1 健康检查口径 —— 仍然成立（定论），维持建议项

- [dispatch.rs#L243-L254 transport_connector](../decisions/019-write-back-plan.md) 未变：MCP 连接一律返回 `McpSource`，而 `HealthResponse.connection_kinds` 仍报注册表里的 kind 列表（dispatch.rs#L16）。
- 当前连接测试走 `Discover`，最终也经 `transport_connector` 解析，实际路由正确；仅是「健康检查语义与路由语义分离」这一易踩坑仍在。维持上轮判定：建议项，不构成缺陷。

### P3-2 call_tool 无审批/接线 —— 已收口（定论）

- [tools/data/call.rs](../decisions/019-write-back-plan.md) `DataCallTool` 已完整落地：`data.call` 工具注册在 [tools/mod.rs#L187](../decisions/019-write-back-plan.md)；`prepare` 走审批卡片（`permanent_allowed: false`，逐次审批，与 ADR-020 决策四「动作型首次调用逐次确认」一致）；`execute` 经 `ConnectorClient.call_tool` 下发 wire 层 `Request::CallTool`，响应落会话产物目录（`.ledger/sessions/<id>/artifacts/<name>.json`），不进数据集批次——与 ADR-020 决策三动作型路径逐字对应。
- 审批键沿用 `(connectionId, resource=tool name, action=Write)`，符合 ADR-011 决策五。

### P3-3 MCP OAuth 刷新范围 —— 仍然成立（推测），建议文档措辞订正

- [mcp.rs#L550](../decisions/019-write-back-plan.md) 仍只支持 `Authorization: Bearer` 头；全仓 grep 无 refresh token 轮换实现。
- ADR-020 决策五「OAuth 凭证存系统钥匙串」与「Bearer 头」并列时仍易误读为刷新已覆盖。维持上轮建议：在 ADR-020 决策五补一句范围说明（本期 Bearer 承载静态 access token，刷新轮换不在本决策范围）。

## 三、本轮复核新增发现

### P3（新）：`RunKind` 戳记在控制面尚无下发方，fail-closed 目前是单边防线

证据：`RunKind` 的唯一生产构造点在测试与 host 解码侧；控制面（ledger-tools / ledger-data / src-tauri）没有任何代码构造 `WriteBackRequest`（见 P2-3）。也就是说，dispatch 层的 fail-closed 校验现在挡住的是「伪造请求」，但还没有任何「合法请求」经过它。

影响：这不是缺陷，是 D3 暂缓的直接推论——控制面接线（D3）落地时，必须保证每个 write_back pass 的 `run_kind` 来自「任务携带 `Some(write_back_plan)`」这一唯一判定源，而非由调用方随手填。建议在 D3 的 spec 里把「run_kind 下发判定 = TaskAnalysisSpec.write_back_plan.is_some()」写成显式契约。

置信度：定论（代码事实）；严重度：P3（D3 落地时自然消解）。

## 四、已拍板决策状态

| 编号 | 上轮决策点 | 拍板结果 | 落地证据 |
| --- | --- | --- | --- |
| D1 | run 类型如何建模 | A：`RunKind` 戳记，`Connection.read_only` 退化删除 | `53739ba` + `bd3bfc2` |
| D2 | PostgreSQL before-image 断链 | A：补齐 Parquet 写出（对齐 SQLite） | `53739ba` 的 `snapshot_pg_rows` |
| D3 | 两道闸门控制面链路排期 | B：connector-host 能力冻结为半成品，控制面链路并入「回写型任务」整体规格再动 | 控制面无调用方为预期状态 |

## 五、置信度汇总

- P2-1、P2-2、P3-2 收口判定：定论（逐条代码证据 + 测试全绿）。
- D3 暂缓状态、P3-1、新增 P3：定论（代码事实）。
- P3-3 OAuth 刷新未覆盖：推测（未见刷新实现，但无法排除未来在控制面补）；建议文档措辞订正。
- 「D3 spec 落地时 run_kind 下发判定」：建议（属未来契约设计，不在本复核裁决范围）。
