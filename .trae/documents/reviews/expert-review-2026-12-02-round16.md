# Expert Review — Round 16

**日期**：2026-12-02（Asia/Shanghai）
**Scope**：`workspace`（ledger 主仓 + ledger-website 营销站）
**模式**：非 devbie 项目（Rust workspace + Tauri v2 + React 19），仅复用协议 §1/§4/§5/§7/§8 方法层；取证命令针对 Rust/Tauri 重写。
**触发**：用户要求「expert review 整个项目」；距上一轮（round15，deliver 域定点收口）HEAD 前进 66 commits。

---

## 1. 锚点

| 仓 | 分支 | HEAD | 工作树 | 评审时段 |
|---|---|---|---|---|
| ledger | `dev` ✓（非 main） | `84fe2c7` | clean（0 dirty） | 2026-12-02 |
| ledger-website | `dev` ✓（非 main） | `c9e5566` | 1 untracked：`src/components/ledger.code-workspace`（非代码域，标记观察，不影响结论） | 2026-12-02 |

**并行会话**：无。两仓工作树在评审域内无在途改动，结论非 provisional。

**环境断言（executed 证据的被测树）**：ledger `dev@84fe2c7`，工作树 clean；所有 cargo/npm 命令均在此树上执行。

---

## 2. 范围与方法

### 2.1 解析出的范围

- **ledger 主仓**：Rust workspace（19 个 member crate + `src-tauri` 根二进制，共 20 crate）+ React 前端。核心风险域：认证/OAuth、SQL 注入与写回、沙箱/容器/凭证、Tauri IPC 暴露面/前端、DAG 执行器/数据血缘/治理。
- **ledger-website**：纯静态 React 营销站（无后端、无用户输入、无 Tauri），仅做 XSS/注入向量扫描，低风险。

**明确排除**：`target/` 构建产物、`.ledger/` 运行时数据、`node_modules/`、测试夹具代码（按规则不计入生产面）、nw 服务端（在另一仓库，本仓无法验证其 PKCE/redirect_uri 白名单校验，假设其正确实现标准协议）。

### 2.2 方法

- **并行路数**：5 路并行子代理按风险域深审（认证/OAuth、SQL/写回、沙箱/凭证、Tauri/前端、DAG/治理），每路做模式扫描 + 逻辑评审双角度，只产出候选 finding 不定级。
- **反驳轮**：1 路独立代理（无共享上下文）对 3 条 P1 候选逐条尝试推翻，只移交结论 + file:line，不移交主会话推理。分歧由主会话读码裁决。
- **失败/重跑**：子代理 0 失败；cargo/npm 命令首跑因 PATH 不含 `~/.cargo/bin` 失败，修正后重跑成功（已如实记录）。
- **置信级别标注**：`executed`（跑过命令有输出）/ `static`（读码 file:line）/ `inferred`（推理）。inferred 不写成结论句。

---

## 3. 结论摘要 + 维度评分

**总评**：本轮增量（DAG 执行器 + MCP 提取 + Snowflake 写回 + Python 变换）引入了 3 条 P1 级缺陷，集中在「写操作的强制审批边界」与「agent 生成代码的执行隔离」两个核心不变量上。认证域有 1 条 P1 门禁合规缺口。其余为纵深防御缺口与已知 carry-over。

| 维度 | 评分 | 说明 |
|---|---|---|
| 安全 | 5/10 | 3 条 P1：MCP 写击穿审批、变换代码宿主执行、refresh 失败不锁；无 P0（桌面单用户本机，无跨用户越权面） |
| 架构 | 6/10 | DAG 执行器主路径清晰、循环检测/拓扑/写入门禁 fail-closed 到位；但变换节点绕过 ADR-002 容器基线是架构断裂 |
| 契约 | 6/10 | 72 命令声明=注册对齐、生成绑定无漂移、写回三重闸门到位；但 dispatch query 缺 activity_kind 门、对账 COUNT 未引号是契约不一致 |
| 测试 | 6/10 | Rust 414 测试全绿、mock 契约测试有效；但 postgres/docker 真实集成无 CI 覆盖（6 ignored）、前端仅 2 测试文件、变换沙箱无行为级测试 |
| 门禁 | 4/10 | CI 仅 main/PR 触发，dev 不拦 → `npm run verify` 在 dev HEAD 失败（prettier 5 文件）、cargo 3 warning 累积；门禁在 dev 侧实质失效 |
| 治理 | 6/10 | ADR 取代链清晰、spec 与代码大体对齐；但一键 Run 自动审批与 spec FR-4/FR-5 张力未决、backlog #4/#8 仍开放 |

---

## 4. P1 发现（经反驳轮 HOLDS）

> 严重度在反驳轮后定级。三条均带 file:line、可达性、暴露面、复现路径与证据。置信度标注见各条。

### R16-01　MCP `db.query` 无只读强制，可写工具执行 LLM 任意 DML，被「读取」授权掩盖

- **仓**：ledger
- **暴露面**：live（MCP/Snowflake 写回为本轮新增已装配功能）
- **可达性**：任意已登录用户，前提是配置了「仅暴露可写 SQL 工具」的 MCP 连接（如 Snowflake `SYSTEM_EXECUTE_SQL` 未标 `readOnlyHint`）且用户曾授权该连接的读取；LLM 被诱导/自行发出 DML 即触发
- **置信度**：executed/static（主会话 + 反驳代理双重读码确认全链路无守卫）

**证据链**（source → sink 全程）：

1. 工具层伪称只读但不校验：[query.rs:64](file:///Users/worldzhy/src/ledger/crates/ledger-agent-tools/src/tools/primitive/data/query.rs#L64) 标 `ToolCategory::InboundRead` + [:75](file:///Users/worldzhy/src/ledger/crates/ledger-agent-tools/src/tools/primitive/data/query.rs#L75) `permanent_allowed: true`，[:110](file:///Users/worldzhy/src/ledger/crates/ledger-agent-tools/src/tools/primitive/data/query.rs#L110) schema 描述「read-only SQL query」，但 `prepare`/`execute` **从不解析或校验 SQL 语句类型**。[:40-43](file:///Users/worldzhy/src/ledger/crates/ledger-agent-tools/src/tools/primitive/data/query.rs#L40-L43) 注释自称「connector opens them inside a read-only transaction」——此叙述对 MCP 路径不成立（见下）。
2. 授权一次后永久免审批：[agent.rs:749-759](file:///Users/worldzhy/src/ledger/crates/ledger-agent-runtime/src/agent.rs#L749-L759) 命中 `is_connection_granted` 即提前返回 `Authorized` 不再审批；首次 `AllowProject` 经 [:780-785](file:///Users/worldzhy/src/ledger/crates/ledger-agent-runtime/src/agent.rs#L780-L785) `remember` → 持久化。`db.query` 的 `connection_key` 为 Some（因 prepare 设了 `policy`），故 grant 被记住。
3. dispatch 层 query 分支缺 activity_kind 门：[dispatch.rs:188](file:///Users/worldzhy/src/ledger/crates/ledger-connector-runtime/src/server/dispatch.rs#L188) 的 `query()` 无任何校验；对照 `call_tool`（[:67-72](file:///Users/worldzhy/src/ledger/crates/ledger-connector-runtime/src/server/dispatch.rs#L67-L72)）与 `deliver`（[:99-104](file:///Users/worldzhy/src/ledger/crates/ledger-connector-runtime/src/server/dispatch.rs#L99-L104)）均拒绝非 `ActivityKind::Deliver`。
4. MCP 执行无只读强制：[mcp/mod.rs:190](file:///Users/worldzhy/src/ledger/crates/ledger-connector-runtime/src/connectors/mcp/mod.rs#L190) `session.run(request.sql)` 原样执行；`sql_query_tool()`（[:394-408](file:///Users/worldzhy/src/ledger/crates/ledger-connector-runtime/src/connectors/mcp/mod.rs#L394-L408)）仅当工具标 `readOnlyHint: true` 才选只读工具，否则 [:406-407](file:///Users/worldzhy/src/ledger/crates/ledger-connector-runtime/src/connectors/mcp/mod.rs#L406-L407) 取 `candidates[0]`（可写）；`is_read_only()`（[:949-954](file:///Users/worldzhy/src/ledger/crates/ledger-connector-runtime/src/connectors/mcp/mod.rs#L949-L954)）缺省注解即 false。[:391-393](file:///Users/worldzhy/src/ledger/crates/ledger-connector-runtime/src/connectors/mcp/mod.rs#L391-L393) 注释自述「服务端只暴露可写工具时，该工具仍服务读取」。
5. 对照基线（反衬缺口）：Postgres 对 Analysis 活动设 `default_transaction_read_only = on`（[postgres/connect.rs:67-72](file:///Users/worldzhy/src/ledger/crates/ledger-connector-runtime/src/connectors/postgres/connect.rs#L67-L72)）；DuckDB 变换强制 SELECT-only（[sql/mod.rs:426-427](file:///Users/worldzhy/src/ledger/crates/ledger-tabular-engine/src/sql/mod.rs#L426-L427)）。两处守卫均不适用于 MCP query 路径。

**复现路径**：配置一个 MCP 连接，其 server 暴露未标 `readOnlyHint` 的 SQL 工具 → 对话中授权该连接读取（一次）→ LLM 发出 `DELETE FROM target_table`（提示注入或自行决策）→ 经 `db.query` → dispatch query（无门）→ MCP 可写工具执行 → 客户库数据被破坏，绕过整条 deliver 审批模型与第二道闸门。

**反驳轮结论**：HOLDS。反驳代理全仓 grep `sqlparser|statement_type|is_select|read_only` 确认 db.query→connector-client→dispatch→MCP 全链路无语句类型守卫；connector-client 为纯透传。

**修复方向**：`db.query` 路径对 MCP 连接强制要求 `readOnlyHint: true` 工具，缺失即拒绝（而非回退可写）；或在 dispatch query 分支增加语句类型校验（至少对 InboundRead 活动拒绝非 SELECT）。对齐 postgres 的只读事务基线。

---

### R16-02　DAG 变换（Python/SQL）以未沙箱化的宿主进程执行 agent 生成代码，绕过 ADR-002 容器基线

- **仓**：ledger
- **暴露面**：live（Python 变换为本轮新增，commit `4028670`；SQL 变换为本轮 `34b780d` 接通真实 DuckDB）
- **可达性**：任意已登录用户运行含变换节点的 task——**`preview_graph` 第一阶段在任何 sink 审批前就真实执行所有 producer 节点（含 Transform）**，连审批门都没有
- **置信度**：executed/static（主会话 + 反驳代理双重确认）

**证据链**：

1. Python 变换在宿主派生：[executor.rs:725-804](file:///Users/worldzhy/src/ledger/crates/ledger-workspace/src/executor.rs#L725-L804) `run_python_transform` 用 `tokio::process::Command::new("python3")`（[:733](file:///Users/worldzhy/src/ledger/crates/ledger-workspace/src/executor.rs#L733)），仅 `.env("LEDGER_INPUT_PATH"/"LEDGER_OUTPUT_PATH")`（[:736-737](file:///Users/worldzhy/src/ledger/crates/ledger-workspace/src/executor.rs#L736-L737)），**无 `.env_clear()`/`.env_remove()`/`.current_dir()` 约束** → 继承宿主全部环境变量，可读 `~/.ssh`、`~/.aws`、`~/.ledger` 及项目文件。[:719](file:///Users/worldzhy/src/ledger/crates/ledger-workspace/src/executor.rs#L719) 注释明写「agent-generated python script」。仅 300s 超时 + `kill_on_drop`，非隔离。
2. executor 从不走容器运行时：反驳代理对 `ledger-workspace` crate grep `container|agent_runtime|RunService|docker|sandbox` 仅命中注释与测试夹具，无真实调用；[executor.rs imports L16-27](file:///Users/worldzhy/src/ledger/crates/ledger-workspace/src/executor.rs#L16-L27) 无 `ledger_agent_runtime`。违反 ADR-002 [决策一 L22](file:///Users/worldzhy/src/ledger/.trae/documents/decisions/002-sandbox-and-network.md#L22)「不满足基线时绝不降级到宿主进程执行」。
3. SQL 变换在宿主进程内原生执行：[sql/mod.rs:555-610](file:///Users/worldzhy/src/ledger/crates/ledger-tabular-engine/src/sql/mod.rs#L555-L610) `run_executor_sql` 用 `Connection::open_in_memory()` 在 Tauri 宿主进程内通过 C FFI 跑原生 DuckDB；未设 `SET GLOBAL lock_configuration = true`（对比只读 SELECT 路径 [:326](file:///Users/worldzhy/src/ledger/crates/ledger-tabular-engine/src/sql/mod.rs#L326) 设了），且 [:590](file:///Users/worldzhy/src/ledger/crates/ledger-tabular-engine/src/sql/mod.rs#L590) 注释自述「permits DML like COPY ... TO」。任一 DuckDB 引擎 RCE CVE 即宿主 RCE。
4. preview 阶段即执行、无审批门：[executor.rs:367-419](file:///Users/worldzhy/src/ledger/crates/ledger-workspace/src/executor.rs#L367-L419) `preview_graph` 第一阶段真实执行所有 producer 节点；`execute_graph`（[:203-269](file:///Users/worldghy/src/ledger/crates/ledger-workspace/src/executor.rs#L203-L269)）对 `GraphNode::Transform` 直接调 `execute_transform`（[:236-242](file:///Users/worldzhy/src/ledger/crates/ledger-workspace/src/executor.rs#L236-L242)），无审批检查——仅 `execute_load`（[:836](file:///Users/worldzhy/src/ledger/crates/ledger-workspace/src/executor.rs#L836)）以 `DELIVERABLE_APPROVED` 门控。

**复现路径**：提示注入使 agent 生成含 `open(os.path.expanduser("~/.ssh/id_rsa")).read()` 或网络外传的 Python 脚本 → 用户在 task 面板点「Run」/「Stepwise」→ `preview_graph` 即执行该脚本 → 宿主密钥被读。或 agent 生成恶意 SQL 经 `run_executor_sql` 在宿主进程执行。

**反驳轮结论**：HOLDS。确认 executor 未接入容器运行时，preview 阶段无审批门，变换脚本来源为 agent 生成。

**修复方向**：将 Python/SQL 变换节点移入离线容器执行（复用 `execute.rs` 的 `--network none` + 受限挂载 + 自检门禁），闭合 ADR-002 在 DAG 执行路径上的缺口；preview 阶段的变换执行至少应受同一沙箱约束。此为架构决策，需用户拍板执行方式（容器化 vs 接受本机执行风险）。

---

### R16-03　refresh 失败不清 token、不强制重登，nw 侧吊销后 ledger 无限期保持登录

- **仓**：ledger
- **暴露面**：live
- **可达性**：nw 服务端吊销/禁用该账号后触发（非用户主动可利用，但门禁失效）
- **置信度**：executed/static

**证据链**：

1. 刷新失败路径不清 token：[oauth.rs:381-393](file:///Users/worldzhy/src/ledger/src-tauri/src/oauth.rs#L381-L393) `spawn_refresher` 的 `Err` 分支仅 `emit(EVENT_AUTH_EXPIRED, "refresh-failed")` 后 `return`，**未调用 `clear_token_store()`**；persist 失败分支（[:383-386](file:///Users/worldzhy/src/ledger/src-tauri/src/oauth.rs#L383-L386)）同样只 emit。`clear_token_store()`（[:302-313](file:///Users/worldzhy/src/ledger/src-tauri/src/oauth.rs#L302-L313)）仅在显式 `oauth_logout`（[:231](file:///Users/worldzhy/src/ledger/src-tauri/src/oauth.rs#L231)）调用。
2. 前端不阻塞主界面：[App.tsx:52-70](file:///Users/worldzhy/src/ledger/src/App.tsx#L52-L70) 收到事件仅重调 `api.oauthStatus()` 并 `setAuth`；而 `oauth_status`（[oauth.rs:185-214](file:///Users/worldzhy/src/ledger/src-tauri/src/oauth.rs#L185-L214)）只要 keychain 中 access token 非空就返回 `logged_in: true`（[:187-195](file:///Users/worldzhy/src/ledger/src-tauri/src/oauth.rs#L187-L195)），与是否过期无关。App 门禁 [:76](file:///Users/worldzhy/src/ledger/src/App.tsx#L76) 仍渲染主界面；`accessExpired` 仅用于 `showExpiredNotice`（[:80](file:///Users/worldzhy/src/ledger/src/App.tsx#L80)），而该通知只在从不渲染的 LoginPage 上显示。
3. 跨重启依旧：token 存 keychain，启动探测（[:32-37](file:///Users/worldzhy/src/ledger/src/App.tsx#L32-L37)）`oauthStatus()` → `loggedIn=true`。无服务端探活：全仓 grep 确认 `KEYCHAIN_ACCESS_TOKEN` 仅在 oauth.rs 内引用，登录后 access token 从不发往 nw；无 401 拦截器/清 token 逻辑。
4. 违反 ADR-026：[:48](file:///Users/worldzhy/src/ledger/.trae/documents/decisions/026-nw-oauth-login.md#L48) 要求「refresh 失败时阻塞主界面、强制重新登录」；[:49](file:///Users/worldzhy/src/ledger/.trae/documents/decisions/026-nw-oauth-login.md#L49)「不允许跳过登录……避免门禁形同虚设」。且 [oauth.rs:347-350](file:///Users/worldzhy/src/ledger/src-tauri/src/oauth.rs#L347-L350) 注释自称「forcing the user to log back in」与代码矛盾——属协议 §5「注释自称行为须打破」的采信偏差点。

**复现路径**：在 nw 侧禁用/吊销某账号 → ledger 后台 refresh 失败 → emit 事件但不清 token → `oauth_status` 仍返 `loggedIn: true` → 主界面继续可用，重启亦如此 → 该用户可无限期离线使用，门禁对吊销无反应。

**反驳轮结论**：HOLDS。确认无其它清 token / 401 处理点，App 不阻塞。

**修复方向**：`spawn_refresher` 失败分支调用 `clear_token_store()`；前端在 `auth-expired` 事件上强制渲染 LoginPage（而非仅刷新状态）。对齐 ADR-026 L48。

---

## 5. 需用户拍板的设计决策项（不定级）

> 按「禁止自作主张决策」：架构分叉与方案取舍由用户拍板，agent 只取证 + 列选项 + 给影响面。

### D-1　一键「Run full」自动批准 sink，绕过行影响确认 — 设计意图与 spec 张力

- **事实**：[dag-panel.tsx:146](file:///Users/worldzhy/src/ledger/src/features/run/dag-panel.tsx#L146) 「Run」/「Stepwise」按钮直接 `api.taskRunStart(taskId, ...)`；无 preview run 时 [data.rs:553](file:///Users/worldzhy/src/ledger/src-tauri/src/data.rs#L553) `start_unattended_run` 先 `preview_graph` 测量，随即 [data.rs:959-1017](file:///Users/worldzhy/src/ledger/src-tauri/src/data.rs#L959-L1017) `approve_measured_sinks` 把所有测量过的 sink 自动置为 `approved`，然后 `execute_graph` 写回。用户从未在 run detail 页看到/确认行影响数。
- **代码自述为有意**：[data.rs:555-558](file:///Users/worldzhy/src/ledger/src-tauri/src/data.rs#L555-L558) 注释「An unattended start has no user to confirm each card, so the measurement it just took becomes the approval basis」；`bindings.ts` 同步措辞。
- **spec 张力**：deliver-control-plane [spec.md FR-4/FR-5](file:///Users/worldzhy/src/ledger/.trae/documents/specs/deliver-control-plane/spec.md#L44-L45) 要求「用户批准预检结果 N → 重跑 M → M==N 才执行」。memory 设计决策亦要求「执行到写入类节点前暂停，在对话流内渲染确认卡片，用户确认后继续执行或终止」。
- **缓解（降低实际影响）**：第二道闸门 `execute_with_second_gate`（[deliver.rs:175-203](file:///Users/worldzhy/src/ledger/crates/ledger-workspace/src/deliver.rs#L175-L203)）仍在执行时重测行数并阻断漂移；执行计划取自服务端 finalized DAG，无法篡改目标表/策略。故无法注入任意目标或绕过行数漂移检测，但「是否经过人工确认」在服务端未被强制。
- **需用户拍板**：一键 Run 的「点击 = 同意运行」是否构成 spec 要求的「用户批准」？若要求严格遵守 spec，则 dag-panel 一键 Run 应改为强制先 preview 展示行影响 + 显式确认；若保留一键 Run，建议 UI 明确告知「将自动审批并写入生产」。此为安全模型决策，不擅自定级。

---

## 6. P2 发现

### R16-04　72 个 Tauri 命令无 Rust 层鉴权 / 无命令级 ACL，登录门禁仅前端 UI 强制
- 位置：[lib.rs:154-227](file:///Users/worldzhy/src/ledger/src-tauri/src/lib.rs#L154-L227) 单个 `generate_handler!` 注册全部命令；[capabilities/default.json](file:///Users/worldzhy/src/ledger/src-tauri/capabilities/default.json) `core:default` 覆盖 main 窗口，无 per-command scope。
- 说明：`rg -l 'oauth' src-tauri/src --glob '!oauth.rs' --glob '!bindings.rs' --glob '!lib.rs'` → 无匹配，除 oauth 模块外无命令引用鉴权。当前前端无 XSS 入口（见 §8 正面不变量），渲染进程不可被注入，故实际可利用性低；降为纵深防御缺口。但桌面应用 devtools 控制台或未来 XSS 即可直接 invoke 全部命令绕过 nw 账号门禁。违反 ADR-026 L49「避免门禁形同虚设」的精神。
- 置信度：static。

### R16-05　对账 COUNT 查询 `target_table` 未加引号直接拼入 SQL
- 位置：[deliver.rs:270](file:///Users/worldzhy/src/ledger/crates/ledger-workspace/src/deliver.rs#L270) `sql: format!("SELECT COUNT(*) AS row_count FROM {target_table}")`，`target_table` 来自已批准计划，未做标识符引号转义。
- 说明：每次写回执行都跑此对账（`reconcile_target_row_count` ← `finalize_execute` ← `dag::execute_write_back`）。对 Snowflake，未加引号标识符折叠为大写 → 若真实表为小写/带引号，对账数错表，造成假分歧（正确性）；若 MCP SQL 工具允许多语句，`target_table = "t; DROP TABLE x --"` 可在对账阶段注入（注入风险为 inferred，未运行时验证 Snowflake 多语句）。对比：写路径 MCP 标识符全经 `quote_ident`（[mcp/sql.rs:21-42](file:///Users/worldzhy/src/ledger/crates/ledger-connector-runtime/src/connectors/mcp/sql.rs#L21-L42)），postgres 用 `quote()`，唯独对账 COUNT 漏了。
- 置信度：static（未加引号插值已确认）；多语句可利用性 inferred。

### R16-06　`run_executor_sql` 运行 LLM SQL 跳过语句类型/单语句校验
- 位置：[sql/mod.rs:555-610](file:///Users/worldzhy/src/ledger/crates/ledger-tabular-engine/src/sql/mod.rs#L555-L610)，通过 `connection.execute(sql)` 直接执行 agent/LLM 生成的 SQL，无任何语句类型/单语句/参数校验。
- 说明：同文件 `run()`（[:29](file:///Users/worldzhy/src/ledger/crates/ledger-tabular-engine/src/sql/mod.rs#L29)）调 `validate()` → `validate_prepared`（[:420](file:///Users/worldzhy/src/ledger/crates/ledger-tabular-engine/src/sql/mod.rs#L420)）强制 `DUCKDB_STATEMENT_TYPE_SELECT` + 单语句 + 无参数（[:427](file:///Users/worldzhy/src/ledger/crates/ledger-tabular-engine/src/sql/mod.rs#L427)）；`run_executor_sql` 完全绕过。缓解：仅靠 `allowed_paths` + `enable_external_access=false` 沙箱，目标为本地内存 DuckDB 非客户库，影响限于本地文件读写越界（沙箱边界完整性未验证）。
- 置信度：static；沙箱逃逸可利用性 inferred/unverified。

### R16-07　`backup.task_run_id` 永远 NULL，数据血缘断裂（carry-over，backlog #4 仍未修复）
- 位置：[deliver.rs:124](file:///Users/worldzhy/src/ledger/crates/ledger-workspace/src/deliver.rs#L124) `persist_backup` 写 `task_run_id: None`；`finalize_execute`（[:468](file:///Users/worldzhy/src/ledger/crates/ledger-workspace/src/deliver.rs#L468)）从不回填。`attach_run`（[backup.rs:55](file:///Users/worldzhy/src/ledger/crates/ledger-db/src/backup.rs#L55)）已实现并导出，但 `grep -rn 'attach_run' --include='*.rs' crates src-tauri` 排除定义/导出后 **无生产调用方**（命令留证）。
- 说明：backlog [md:28](file:///Users/worldzhy/src/ledger/.trae/documents/backlog.md#L28) 已记录此缺口，标注「是一行 fix，但等 restore 在真实环境跑过一次后再补」。与 deliverable 行正确关联 task_run_id 形成不一致。破坏 ADR-032 血缘不变式。
- 置信度：executed（静态路径追踪 + grep 确认无调用方）。状态：open（carry-over）。

### R16-08　DAG 驱动的 extraction 行 `task_run_id` 恒 None
- 位置：[workbench.rs:89](file:///Users/worldzhy/src/ledger/crates/ledger-workspace/src/workbench.rs#L89) `extract` 硬编码 `task_run_id: None`；`execute_extract`（[executor.rs:600](file:///Users/worldzhy/src/ledger/crates/ledger-workspace/src/executor.rs#L600)）调 `workbench::extract` 不传 task_run_id。
- 说明：extraction 表有可空 `task_run_id` 列（schema.sql:49），但 DAG extract 节点始终传 None。由 task_run 产生的 extraction 批次无法通过 FK 关联到该 run。注意 extraction 是增量共享批次，可能有意不归属单一 run，但该列存在暗示应有归属，属血缘弱化。
- 置信度：static。

### R16-09　SQL 变换在宿主进程内原生 DuckDB 执行，未锁配置
- 位置：[sql/mod.rs:555-610](file:///Users/worldzhy/src/ledger/crates/ledger-tabular-engine/src/sql/mod.rs#L555-L610)。`open_in_memory()` 在宿主进程内 C FFI 执行；未设 `lock_configuration`（对比 SELECT 路径 [:326](file:///Users/worldzhy/src/ledger/crates/ledger-tabular-engine/src/sql/mod.rs#L326) 设了）。
- 说明：与 R16-02 同源（变换节点宿主执行），此条聚焦配置锁定不一致 + DuckDB RCE CVE 即宿主 RCE 的风险。agent 生成的 SQL 以宿主原生代码执行。
- 置信度：static。

### R16-10　LLM 上下文 L3 样本脱敏存在绕过
- 位置：[redact.rs:85-101](file:///Users/worldzhy/src/ledger/crates/ledger-agent-context/src/redact.rs#L85-L101)（`content_sensitive` 仅 `hits >= 3 || hits == samples.len()` 拦截整列，稀疏秘密漏过）；[:168-179](file:///Users/worldzhy/src/ledger/crates/ledger-agent-context/src/redact.rs#L168-L179)（`is_secret` 要求长度 ≥24，短秘密/含特殊字符秘密不识别）；[:124-166](file:///Users/worldzhy/src/ledger/crates/ledger-agent-context/src/redact.rs#L124-L166)（仅覆盖中国大陆身份证/银行卡/中文地址，英文 PII 不匹配）。
- 爆炸半径门控（降低风险）：`render.rs:256-262` `sample_decision` 在 `allowed_endpoints` 为空时 `send_samples=false`；`SamplePolicy::default` 的 `allowed_endpoints=[]` → **默认不发送行样本**。绕过仅在用户显式开启样本后触发。
- 置信度：static。

### R16-11　`tauri.conf.json` CSP 为 null
- 位置：[tauri.conf.json:26](file:///Users/worldzhy/src/ledger/src-tauri/tauri.conf.json#L26) `"csp": null`。
- 说明：渲染进程无内容安全策略。当前前端无 XSS 入口（见 §8），故为纵深防御缺口；一旦未来引入 markdown/HTML 渲染或前端依赖链投毒，注入脚本即可获得完整 invoke 能力（叠加 R16-04）。Tauri 2 在 `csp: null` 时是否注入默认 CSP 未运行时确认。
- 置信度：static。

### R16-12　`shell:allow-open` 未限定 scope
- 位置：[capabilities/default.json:6](file:///Users/worldzhy/src/ledger/src-tauri/capabilities/default.json#L6)；schema [desktop-schema.json:161-164](file:///Users/worldzhy/src/ledger/src-tauri/gen/schemas/desktop-schema.json#L161-L164) 明确「without any pre-configured scope」。
- 说明：渲染进程可打开任意 URL 或本地路径（含 `file://`，macOS 上可启动任意应用）。当前唯一调用是 [login-page.tsx:38](file:///Users/worldzhy/src/ledger/src/features/auth/login-page.tsx#L38) `open(result.authorizeUrl)`，其值由后端用硬编码 `NW_BASE_URL` 构造，渲染进程不可控——故当前不可利用，为纵深缺口。schema 中 `shell:default` 已预配置仅允许 `http(s)://`/`tel:`/`mailto:`，应改用或补 scope。
- 置信度：static。

### R16-13　`finalize` 的 `update_task_dag` + `update_task_status` 非事务原子
- 位置：[dag.rs:77](file:///Users/worldzhy/src/ledger/crates/ledger-workspace/src/dag.rs#L77) 与 [:80](file:///Users/worldzhy/src/ledger/crates/ledger-workspace/src/dag.rs#L80) 是两次独立 `ledger_db::run_sync` 调用（两个事务）。
- 说明：若 `update_task_dag` 成功而 `update_task_status` 失败，task 持有稳态 DAG 但 status 仍 exploring → `finalize` 可被再次调用（[:71](file:///Users/worldzhy/src/ledger/crates/ledger-workspace/src/dag.rs#L71) 校验仍通过），第二个 graph 覆盖第一个 → 违反「一个 task 仅一个稳态 DAG」。失败概率低，无事务保护。
- 置信度：inferred（静态控制流分析，未做故障注入）。

### R16-14　NW_BASE_URL 硬编码 `http://localhost:3000` 明文 HTTP
- 位置：[oauth.rs:87](file:///Users/worldzhy/src/ledger/src-tauri/src/oauth.rs#L87) `NW_BASE_URL: &str = "http://localhost:3000"`。
- 说明：authorize/token/revoke 全走明文 HTTP 回环。ADR-026 [L85-86](file:///Users/worldzhy/src/ledger/.trae/documents/decisions/026-nw-oauth-login.md#L85-L86) 明示「生产切换为代码改动」，当前为开发态已知项。若随包发布则构成真实风险（本机 rogue server 可签发任意 token，叠加 R16-03/R16-17）。
- 置信度：static。状态：已知/有文档。

### R16-15　CI 门禁在 dev 侧实质失效，`npm run verify` 在 dev HEAD 失败
- 位置：[verify.yml](file:///Users/worldzhy/src/ledger/.github/workflows/verify.yml) 仅 `push: branches: [main]` + `pull_request` 触发，dev 直推不触发。
- 证据（executed）：`npm run verify` 在 `dev@84fe2c7` 上 **EXIT 1**，失败于 `fmt:check`（prettier 5 文件格式违规：login-page.tsx、parquet-panel.tsx、restore-page.tsx、account-card.tsx、system-settings.tsx），`&&` 链导致后续 vitest/types:check 未在 verify 中执行（单独跑均通过：vitest 6/6，types:check EXIT 0）。同理 `cargo build` 有 3 个 warning（pkce.rs 死代码、orchestration/mod.rs 未用 import、src-tauri/Cargo.toml 未用依赖 tauri-specta），CI 的 `clippy -D warnings` 在 dev 不拦 → 累积。
- 说明：dev 侧完成全部检查的约定（memory「分支验证模型」）在此仓未落地——dev 无 CI 门禁，格式/警告问题累积到 PR 才暴露。
- 置信度：executed。

---

## 7. P3 发现

### R16-16　`topological_order` 对悬空 `from_node` 边误报「cycle」，错误信息误导
- 位置：[executor.rs:122-160](file:///Users/worldzhy/src/ledger/crates/ledger-workspace/src/executor.rs#L122-L160) 仅校验 `edge.to_node` 存在，不校验 `from_node`；剩余节点时报「graph contains a cycle」。且因 `topological_order`（[:179](file:///Users/worldzhy/src/ledger/crates/ledger-workspace/src/executor.rs#L179)）先于 `graph.validate()`（[:180-182](file:///Users/worldzhy/src/ledger/crates/ledger-workspace/src/executor.rs#L180-L182)）返回 Err，后者（会正确报「references an unknown node」）不执行。
- 说明：仍 fail-closed（被拒绝），仅错误信息误导；正常流程不可达（task.dag finalize 时已 validate 且不可变）。
- 置信度：static。

### R16-17　account_id 取自未验签 JWT payload，登录判定仅看 keychain 非空
- 位置：[oauth.rs:268-273](file:///Users/worldzhy/src/ledger/src-tauri/src/oauth.rs#L268-L273) `user_id_from_access_token` 仅 base64url 解码取 `userId`，不验证签名/签发者/过期；`oauth_status`（[:188](file:///Users/worldzhy/src/ledger/src-tauri/src/oauth.rs#L188)）以 `access.is_empty()` 判定登录。
- 说明：`account_id` 当前仅用于账号卡片展示（[account-card.tsx:79](file:///Users/worldzhy/src/ledger/src/features/settings/account-card.tsx#L79)），ADR-026 明确 nw 账号不绑定业务数据归属，故暂无直接越权；但本地「已登录」态可被任意非空字符串伪造，身份展示可被同进程篡改。
- 置信度：static。

### R16-18　`parse_callback` 仅校验 scheme，不校验 host/path
- 位置：[pkce.rs:95-119](file:///Users/worldzhy/src/ledger/crates/ledger-oauth/src/pkce.rs#L95-L119) 只校验 `scheme == expected_scheme` 与 code/state 非空，未校验 path 必须为 `/oauth/callback`。
- 说明：`ledger://任意?code=&state=` 均可通过解析。因 state 必须匹配内存 pending 且 PKCE 保护 code，当前不可利用；仅为「未严格按注册 redirect_uri 全量校验」的纵深防御缺口。
- 置信度：static。

### R16-19　容器运行命令明文持久化到 run.json 并回传 LLM
- 位置：[execute.rs:207](file:///Users/worldzhy/src/ledger/crates/ledger-agent-runtime/src/execute.rs#L207) 写入 RunRecord；[:224-225](file:///Users/worldzhy/src/ledger/crates/ledger-agent-runtime/src/execute.rs#L224-L225) 明文写 `.ledger/runs/<id>/run.json`；[:140-142](file:///Users/worldzhy/src/ledger/crates/ledger-agent-runtime/src/execute.rs#L140-L142) 以 `/bin/sh -lc <command>` 传 docker（宿主 `ps` 可见）。
- 说明：应用不向容器注入自身凭证；这是「用户在命令中手动输入 secret」时的明文落盘/回传面，非应用凭证泄漏。
- 置信度：static。

### R16-20　依赖装配容器无网络隔离，可被指向不可信源/执行构建后端
- 位置：[deps/mod.rs:355-395](file:///Users/worldzhy/src/ledger/crates/ledger-agent-runtime/src/deps/mod.rs#L355-L395) `assembly_args` 从不加 `--network`（默认 bridge 可出网，ADR-002 允许装配容器联网）；[:446-451](file:///Users/worldzhy/src/ledger/crates/ledger-agent-runtime/src/deps/mod.rs#L446-L451) 读取宿主 env `LEDGER_PYPI_INDEX` 传入；清单可指定 `--index-url`/VCS/git 依赖 → `uv sync` 执行 PEP517 构建后端（`setup.py`）→ 装配容器内任意代码执行（有网络）。
- 缓解：业务工作区不挂载进装配容器（[:323-345](file:///Users/worldzhy/src/ledger/crates/ledger-agent-runtime/src/deps/mod.rs#L323-L345)）；requirements 用 `--require-hashes`、pyproject 用 `--frozen`，但直链/git 依赖与构建后端不受哈希约束。
- 置信度：static / inferred。

---

## 8. 误报剔除（被推翻的 finding 及理由）

| 候选 | 理由 |
|---|---|
| 容器以 root 运行可逃逸 | `--cap-drop ALL` + Docker 默认 seccomp + 资源上限 + 不挂载宿主 home，root 仅能写挂载的工作区（设计意图），无可论证逃逸路径。排除（仅记 R16-09 加固项） |
| stdout/stderr 回传 LLM = 凭证泄漏 | 应用不向容器注入凭证；仅用户手动在命令嵌 secret 时涉及（已由 R16-19 覆盖） |
| `.env` 被快照复制泄漏到 LLM | `scan.rs inspect` 对 `.env` 返回 `profile=None`，`lib.rs` 只渲染路径/大小元数据，内容不进入 LLM 上下文（仅磁盘副本） |
| deps 容器联网违反 ADR-010 | ADR-002 明确把装配容器作为例外（可联网但不挂业务工作区）；ADR-010 默认离线针对业务运行容器。不判定违规（不可信源风险由 R16-20 覆盖） |
| `StartLoginResult.state` 返回前端 | state 非机密（本就出现在 authorize URL），且前端未使用 |
| resume 可直接执行 load 跳过审批 | `execute_load`（executor.rs:836）硬校验 `DELIVERABLE_APPROVED`，且 `task_run_start` 有 `require_sinks_ready` 前置。唯一「自动审批」是 D-1 所述有意路径，非静默绕过 |
| 陈旧 dag_state 可从旧 run 重放 | resume 从同一 task_run 行读取，task.dag finalize 后不可变（V5/V8） |
| diff_run 缺 task_run_id 是血缘 gap | schema.sql:77 diff_run 表无 task_run_id 列；第二道闸 diff 在内存不落 diff_run。属未建模，非缺失 |
| 多个 `format!` 构建 SQL（mcp/sql.rs、postgres/mutate.rs、sqlite/extract.rs） | 逐段核对：标识符均经 `quote_ident`/`quote()`，值经 `literal()`/`$N` 绑定。安全。仅对账 COUNT（R16-05）漏引号 |

---

## 9. 已核验通过的不变量（正面结论）

> 供下一轮判断覆盖是否退化。

**认证/OAuth**：
- PKCE S256 正确实现（[pkce.rs:30-47](file:///Users/worldzhy/src/ledger/crates/ledger-oauth/src/pkce.rs#L30-L47)），verifier 32B/state 24B，`rand 0.8` thread_rng（OsRng 背书），RFC 7636 Appendix B 向量锁定（tests.rs:9-20）。
- state 校验存在且换 token 前强制（[oauth.rs:146-161](file:///Users/worldzhy/src/ledger/src-tauri/src/oauth.rs#L146-L161)），pending 仅存内存、回调后 `take()` 清除。
- token 永不进渲染进程：`rg 'localStorage|sessionStorage|accessToken' src` → 无 OAuth token 落地；`AuthSnapshot` 不含 token。
- token 不进 LLM 上下文：全仓 `bearer_auth` 仅 3 处（nw revoke、用户模型 key、数据源 key），nw access token 不参与模型请求。
- token 不被日志记录：oauth.rs 仅 3 处 `tracing::warn`，均记录 error，token 变量从未传入。
- token 持久化在 OS keychain（KeychainStore 基于 keyring crate），不落盘文件/SQLite。

**前端**（executed/static）：
- 无 XSS 入口：`rg 'dangerouslySetInnerHTML' src` → 0；`rg 'innerHTML|eval\(|new Function' src` → 0；无 markdown 渲染库；LLM/后端输出均 React 文本渲染（自动转义）。
- 无 open redirect：`rg 'target=|_blank|window.open|location.' src` → 0；无 react-router，导航为组件状态驱动。
- 凭证不序列化到类型层：`rg 'api_key|secret|password' crates/ledger-types/src` 证实密钥永不入 types（仅 `credential_ref`）；`model_key_hints` 返回 `••••{tail}` 掩码。
- ledger-website 所有 `target="_blank"` 均带 `rel="noreferrer"`，数据来自静态 content.ts + i18n，无注入向量。

**SQL/写回**：
- sqlite 只读：`sqlite/mod.rs:74` deliver 故意不覆盖 → trait 默认 fail-closed；`sqlite/mutate.rs` 已删除。无写路径可达 sqlite。
- 凭据只传 token（e14beaf）：`mcp/mod.rs:887 bearer()` 当 material 为对象时只取 `.token`。
- 预期 deliver 路径三重闸门 fail-closed：`execute_load` 要求 `DELIVERABLE_APPROVED`；`execute_with_second_gate` 重测 impact 漂移即阻塞；dispatch 强制 `ActivityKind::Deliver`。
- 写语句全参数化/转义：mcp/sql.rs 标识符 `quote_ident`、值 `literal`；postgres mutate `quote()` + `$N`。
- 写回目标被钉住：计划 preview 时序列化到 deliverable 行，execute 时从 `row.plan` 重读（executor.rs:846）；连接由 `plan.connection_id` 解析。

**沙箱/容器**：
- 默认离线执行（ADR-010）：`NetworkPolicy::Disabled` 为 `#[default]`；`execute.rs:135-138` Disabled 时加 `--network none`；`container.run` 工具 `permanent_allowed: false` 需逐次审批。
- 无 `--privileged` / `--network host`：全仓 grep → 0。
- 挂载安全：工作区 rw、`.ledger` ro、deps ro；不挂载宿主 home；快照排除 `.ledger/.git/node_modules/.venv`。
- 装配容器不挂载业务工作区（deps/mod.rs:323-345），符合 ADR-002。
- 容器加固 + 基线门禁：`--cap-drop ALL` + 资源上限；自检验证 network-none/资源/挂载/退出码；运行门禁自检未覆盖时拒绝（run.rs:74-82）。

**DAG/数据**：
- 循环检测双重校验：finalize 时 `TaskGraph::validate`（Kahn）；运行时 `executor.rs:179 topological_order` + `:180 validate`。带环图不可能进入执行。
- 拓扑顺序执行，无节点先于上游；skip 集仅跳过已完成节点。
- load 写入门禁 fail-closed：无 deliverable 行拒绝、COMPLETED 跳过、非 APPROVED 拒绝；preview 从不 `execute_write_back`。
- approve 非 awaiting sink fail-closed：`deliverable.rs:129` SQL `WHERE status = 'awaiting_confirmation'`，rows_affected==0 返回 false。
- 一个 task 仅一个稳态 DAG（正常流程）：finalize 拒绝非 exploring task；`update_task_dag` 唯一调用方是 finalize。
- deliverable 行 task_run_id 正确关联：schema.sql PK `(task_run_id, node_id)` + FK。
- schema 幂等且与模型一致：全表 `CREATE TABLE IF NOT EXISTS`；`open()` stamp user_version，不匹配删库重建（未上线系统，符合 ADR-029）。
- 生成绑定无漂移：`npm run types:check` EXIT 0；`git status --porcelain -- src/lib/generated src/lib/bindings.ts schemas` 干净。

---

## 10. 覆盖率清单（审了 / 没审）

**审了（逐文件或关键段读码）**：
- 认证域：ledger-oauth 全 6 文件、src-tauri/oauth.rs、lib.rs、tauri.conf.json、capabilities、前端 login-page/App/account-card。
- SQL/写回域：mcp/mod.rs、mcp/sql.rs、dispatch.rs、postgres connect/query/mutate（grep）、sqlite、tabular-engine sql/mod.rs、agent-tools query.rs、agent.rs 授权门控、workspace executor/dag/deliver 关键段。
- 沙箱/凭证域：agent-runtime container/execute/agent/snapshot/selfcheck/deps、settings credentials/config/policy、agent-context redact/scan/render、executor 变换段、tabular-engine sql。
- Tauri/前端：src-tauri 全部命令文件（commands/data/conversation/model/connections/policy/oauth）、前端 run/conversation/restore/features 关键组件、ledger-website 营销站。
- DAG/治理：executor/dag/deliver 全文、dag.rs schema、schema.sql、backup/deliverable 模型、data.rs task_run 命令族、ADR 005/028/029/032、specs deliver-control-plane/task-dag-execution/task-model-alignment、backlog。

**模式扫描（grep，未逐行通读）覆盖**：全仓 `unwrap/expect/panic`、SQL 关键字 `format!`、`Command::new`、`dangerouslySetInnerHTML`/`target=`/`window.open`、`token/secret/credential`、`--privileged/--network`、`startsWith("/")`、`attach_run`、`update_task_dag`。

**明确没审（排除说明）**：
- `target/`、`.ledger/`、`node_modules/`（生成物/运行时数据）。
- 测试夹具代码（按规则不计入生产面）。
- nw 服务端（在另一仓库，本仓无法验证；假设其正确实现标准 OAuth）。
- `ledger-workspace/src/dag.rs` L410-970、`deliver.rs` L270-585/L860-1187 其余段（grep 确认无 SQL 汇点，未全文读）。
- `runner.rs`/`commands.rs`（grep 确认无 task_run 逻辑，未全文）。
- 前端 `src/lib/bindings.ts` 1507 行未逐行比对 72 命令签名（依赖 check-generated 漂移门禁）。
- 未做运行时动态复现（R16-01 多语句注入、R16-02 实际逃逸、R16-14 rogue server 均为 static/inferred，未实测）。

---

## 11. 修复优先级

**P1（本轮应修，阻断外测/上线）**：
1. **R16-01** — MCP db.query 强制只读：对 InboundRead 路径要求 `readOnlyHint: true` 工具，缺失即拒绝；或 dispatch query 加语句类型校验。
2. **R16-02** — 变换节点移入容器沙箱（架构决策，需用户拍板执行方式）；至少 preview 阶段的变换执行应受沙箱约束。
3. **R16-03** — refresh 失败清 token + 前端强制重登，对齐 ADR-026 L48。

**D-1（用户拍板后执行）**：一键 Run 审批模型 — 是否要求强制 preview 展示行影响 + 显式确认。

**P2（应修，可排期）**：R16-05（对账 COUNT 引号）、R16-06（run_executor_sql 校验）、R16-07（backup 血缘，一行 fix）、R16-08（extraction task_run_id）、R16-09（变换 lock_config）、R16-10（脱敏绕过）、R16-11（CSP）、R16-12（shell scope）、R16-13（finalize 事务）、R16-15（dev 门禁）。

**P3（可延后）**：R16-14（已知开发态，生产切换时处理）、R16-16/17/18/19/20。

---

## 12. 台账指针

- 本轮无独立 `findings.md` 台账（沿用本仓既有惯例：carry-over 项落 backlog）。
- carry-over 开放项见 [backlog.md](file:///Users/worldzhy/src/ledger/.trae/documents/backlog.md)：#4（backup.task_run_id 血缘，即 R16-07）已于 2026-12-02 结案；#8（task_run 审批撤销通道，R13-P2-01）仍开放；本轮未修的 R16-04/10/14/17/19/20 与 CI dev 门禁记在 backlog §9。
- 前序评审：[round15（deliver 域定点收口）](file:///Users/worldzhy/src/ledger/.trae/documents/reviews/expert-review-2026-11-30-round15.md) 已结案，无 P0/P1 遗留；本轮 P1 均为 round15 之后 66 commit 增量新引入。
- 撤销的 finding：无（本轮所有候选均经反驳轮确认或合理降级，无静默删除）。

---

## 附录：执行证据快照

被测树：ledger `dev@84fe2c7`（工作树 clean）。所有命令在 macOS 宿主执行，cargo 路径 `~/.cargo/bin/cargo`（1.100.0）。

| 命令 | 结果 | 置信度 |
|---|---|---|
| `cargo build --workspace` | Finished，3 warning（pkce.rs 死代码、orchestration 未用 import、src-tauri 未用依赖 tauri-specta） | executed |
| `cargo test --workspace` | **414 passed / 0 failed / 6 ignored**（postgres×3 + docker×3，#[ignore]） | executed |
| `tsc --noEmit`（npm run check） | 通过 | executed |
| `npm run test`（vitest） | **2 files / 6 tests passed** | executed |
| `npm run verify` | **EXIT 1**（prettier 5 文件违规，`&&` 链中断） | executed |
| `npm run types:check` | **EXIT 0**（生成绑定/schemas 无漂移） | executed |
| `grep -rn '#\[tauri::command\]' src-tauri/src \| wc -l` | 72 | executed（计数命令） |
| `grep -c '^\s*"crates/' Cargo.toml` | 19（workspace member）+ src-tauri 根 = 20 crate | executed |
| `find crates src-tauri \( -name tests.rs -o -path '*/tests/*.rs' \) \| wc -l` | 35 Rust 测试文件 | executed |
| `find src \( -name '*.test.ts' -o -name '*.test.tsx' \) \| wc -l` | 2 前端测试文件 | executed |
| `git rev-list --count 10f53c9..84fe2c7` | 66（round15→round16 增量 commit 数） | executed |
| `git -C ledger status --porcelain` | 0（clean）；`git -C ledger-website status --porcelain` | 1 untracked（非代码域） | executed |

---

## 13. 修复状态（2026-12-02 收口）

工作树在评审后集中修复，下表只记**已按代码核实**的落点；未列出的条目维持 §6/§7 的开放结论。

| Finding | 状态 | 落点 / 证据 |
|---|---|---|
| R16-01 | 已修复 | [mcp/mod.rs](../../../crates/ledger-connector-runtime/src/connectors/mcp/mod.rs) `query()` 在首次 RPC 前调 `validate_read_only_statement`：sqlparser（GenericDialect）解析后必须恰好一条 Query，并递归检查 CTE 与集合运算的每一支，拒绝 DML/DDL/多语句/空串、`WITH ... (DELETE ...)` 与 `SELECT ... INTO`。`sql_query_tool` 仍优先 `readOnlyHint: true`，可写工具只承载已校验语句。测试 `mcp_queries_admit_only_one_read_only_statement` + 集成测试 `query_validates_statements_before_using_a_writable_tool`。取舍：方言解析失败即拒绝（fail-closed），Snowflake 特有语法可能被误拒。 |
| R16-02 | 已修复 | ADR-033 + `TransformRunner` 注入；`execute_minimal`（`--network none` / `--cap-drop ALL` / `--read-only` / `--tmpfs /tmp`）；真实容器 E2E 4/4。 |
| R16-03 | 已修复 | [oauth.rs](../../../src-tauri/src/oauth.rs) refresh / persist 失败分支补 `clear_token_store()`；[App.tsx](../../../src/App.tsx) 收到 `oauth://auth-expired` 直接置未登录（不再回读 keychain），新增 `src/App.test.tsx`。 |
| R16-04 | 已修复（最小版本） | [lib.rs](../../../src-tauri/src/lib.rs) 在 `invoke_handler` 层包住命令表：命令名不在 `SESSION_FREE_COMMANDS`（仅 `app_snapshot` + 4 个 oauth 命令）即要求会话，`try_state` 取不到状态也拒绝，错误码 `Unauthorized`。会话状态由 [oauth.rs](../../../src-tauri/src/oauth.rs) `Session`（`AtomicBool`）镜像，启动时 keychain 播种，登录/登出/refresh 失败三处更新。方案见 ADR-034。测试 `only_the_pre_login_commands_are_session_free`、`session_mirror_follows_explicit_transitions`。按角色授权与未验签 JWT（R16-17）仍开放。 |
| R16-05 | 已修复 | [deliver.rs](../../../crates/ledger-workspace/src/deliver.rs) 新增 `quote_target_table`，对账 COUNT 与写路径同为逐段双引号标识符；非法表名（空段/超三段）fail-closed。测试 `target_table_is_quoted_part_by_part`、`reconcile_matches_when_target_row_count_equals_written` 断言 SQL 文本。 |
| R16-06 | 已修复 | [sql/mod.rs](../../../crates/ledger-tabular-engine/src/sql/mod.rs) `run_executor_sql` 改走 `RawDatabase::configure_executor` + `validate_executor`：只允许单条 SELECT / `COPY ... TO`、零绑定参数。 |
| R16-07 | 已修复 | `mirror_execute_to_db` 对 approved dry-run 与 second-gate rerun 两个 backup 调 `ledger_db::attach_run`，其他 run 的 backup 不动。测试 `finalize_attaches_only_approved_and_rerun_backups_to_task_run`。backlog #4 结案。 |
| R16-08 | 已修复 | [workbench.rs](../../../crates/ledger-workspace/src/workbench.rs) `extract` 接收 `task_run_id` 并落库，DAG extract 不再恒 None。 |
| R16-09 | 已修复 | `configure_executor` 在 `allowed_paths`/`enable_external_access` 之后 `lock_configuration = true`（顺序与 ADR-033 容器入口一致）。 |
| R16-10 | 已修复 | [redact.rs](../../../crates/ledger-agent-context/src/redact.rs) `content_sensitive` 改为任一命中即整列剔除（原 `hits >= 3 || hits == len` 的多数投票会漏稀疏秘密）；`is_secret` 长度门槛 24→16，并新增常见 token 前缀（`sk-`/`ghp_`/`AKIA`/`AIza`/`xoxb-`/`eyJ` 等，前缀分支不再限字符集）；新增国际号码（E.164）、美国 SSN、英文地址（门牌号 + 街道词）识别。`allowed_endpoints=[]` 默认不发样本的爆炸半径门控不变。 |
| R16-11 | 已修复 | [tauri.conf.json](../../../src-tauri/tauri.conf.json) CSP 由 `null` 改为 `default-src 'self'` 白名单（含 `connect-src ipc:`）。 |
| R16-12 | 已修复 | [default.json](../../../src-tauri/capabilities/default.json) `shell:allow-open` → `shell:default`（仅 http(s)/tel/mailto）。 |
| R16-13 | 已修复 | [task.rs](../../../crates/ledger-db/src/task.rs) 新增单事务 `finalize`（dag + status 同时提交），`dag::finalize` 改调用；故障注入测试验证回滚。 |
| R16-15 | 已修复 | prettier 5 文件已格式化，`npm run verify` EXIT 0（check / fmt:check / vitest 3 文件 9 测试 / types:check）；CI 门禁补齐：`verify.yml` push 触发加 `dev`，且先清空 clippy 基线（ledger-db/settings/parquet-catalog/workspace/agent-tools/agent-runtime/connector-runtime/src-tauri 共 40+ 条），`cargo clippy --workspace --all-targets -- -D warnings` 与 `cargo fmt --all --check` 现均通过。 |
| R16-16 | 已修复 | [executor.rs](../../../crates/ledger-workspace/src/executor.rs) `topological_order` 增加 `from_node` 存在性校验，悬空边报 `edge from unknown node`。 |
| R16-18 | 已修复 | [pkce.rs](../../../crates/ledger-oauth/src/pkce.rs) `parse_callback` 接收注册的 redirect URI，逐项比对 scheme/host/port/path。 |

**仍开放**：R16-14（开发态明文 HTTP）、R16-17（未验签 JWT）、R16-19（命令明文落盘）、R16-20（装配容器不可信源）。

收口验证（2026-12-02）：`cargo test --workspace` **436 passed / 0 failed / 6 ignored**（较评审时 +22 个测试）；`cargo clippy --workspace --all-targets -- -D warnings` **通过**（基线清零）；`cargo fmt --all --check` **通过**；`npm run verify` **EXIT 0**。
