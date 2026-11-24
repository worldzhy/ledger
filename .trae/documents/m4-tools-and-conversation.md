# M4 外部工具与会话壳

## 背景

ADR-007 规定外部访问必须接口化、宿主侧执行、三重审批、逐次审计；ADR-008 规定模型调用的上下文装配与数据出口；ADR-009 规定校验契约；ADR-010 规定执行期默认离线。M1–M3 只完成了容器执行与依赖装配，没有任何外部通道，也没有会话入口。

已确认的范围：

- 三个工具都做真实实现：`db.query`、`data.fetch`、`model.infer`。
- 会话壳提前到本里程碑，作为工具的自然触发面与审批入口。
- 首次调用默认逐次确认；项目级永久允许写入 `.ledger/policy.json`。

不在本里程碑：容器内脚本直连工具（`ledger-tool` 桥接）、四项预算、工具并发与取消。（L3/L4 数据出站已在 M4.1 按 ADR-008 落地，见下文。）

## 决策结论

| 编号 | 事项 | 选项 | 影响 | 结论 |
| --- | --- | --- | --- | --- |
| D1 | 数据库范围与驱动 | A. `sqlx` Any，三库；B. 每库独立驱动；C. 先 SQLite + PostgreSQL | A 一套异步代码覆盖三类库，依赖重、Any 类型映射有限；B 类型保真最好、维护面三份；C 覆盖首批场景、最轻 | **C**。`sqlx` Any + SQLite / PostgreSQL，只读账号 + 只读事务双保险；MySQL 有真实需求再加 |
| D2 | 模型协议 | A. OpenAI 兼容 Chat Completions（可配 base URL / model，SSE）；B. Anthropic 原生；C. 双适配器 | A 覆盖 OpenAI、DeepSeek、vLLM、Ollama、多数私有网关；B 需另写一套消息与工具格式；C 工作量接近翻倍 | **A**。先跑通一条协议，适配层留接口 |
| D3 | 会话流式 | A. SSE 流式，增量写入持久消息块；B. 非流式，整段返回 | A 长回答与多步工具循环体验好，需处理增量合并与断流；B 实现简单，等待时间长 | **A** |
| D4 | 凭证存储 | A. 系统钥匙串，配置只存 `credentialRef`；B. 加密配置文件，主密钥放钥匙串 | A 无明文落盘、随系统账户保护，非 macOS 需 Secret Service；B 可移植但多一层自管加密 | **A** |
| D5 | 会话工具范围 | A. 完整 agent 循环，但 `model.infer` 不进循环；B. 三工具都可由模型在循环内调用；C. 仅聊天，工具走独立面板 | A 覆盖 `db.query` / `data.fetch` 的真实多步任务，避免会话模型递归调用自己；B 灵活但易产生套娃调用与不可控费用；C 与“会话壳作为工具触发面”的已确认范围矛盾 | **A** |
| D6 | 会话与审计落盘 | A. 工作区 `.ledger/sessions/<id>/`；B. 应用数据目录 | A 与运行记录同源、随项目迁移、可审计；容器对 `.ledger` 只读可见会话内容；B 隔离容器但不可随项目追溯 | **A** |

## 设计要点

### 分层

- 新增 crate `crates/ledger-tools`：工具协议、策略、审计、会话存储、模型客户端、预览。只依赖 `ledger-core`，不依赖 Tauri，便于单元测试。
- 新增 crate `crates/ledger-agent`：会话编排、工具计划与审批、多步循环、按会话串行锁。依赖 `ledger-tools` 与 `ledger-core`，不依赖 Tauri。
- `src-tauri` 只做三件事：把 Tauri 事件/命令适配成 `ApprovalGate` 与 `EventSink`，实现容器执行适配器 `CommandRunner`，以及持有钥匙串与工作区路径。
- 容器不参与工具调用；工具全部在宿主进程执行，执行期网络口径不变（ADR-010）。`container.run` 复用与手动运行相同的执行路径，默认离线。

### 工具契约

统一请求/响应均为 JSON，带 `protocol: 1`。

| 工具 | 输入 | 输出 |
| --- | --- | --- |
| `db.query` | `connectionId`、`sql`、`params`、`maxRows` | 结果 CSV 路径、行数、列 schema、字节数、哈希 |
| `data.fetch` | `method`、`url`、`headers`、`bodyPath`、`maxBytes` | 响应体文件路径、状态码、字节数、哈希 |
| `model.infer` | `endpointId`、`inputPath`、`instruction`、`maxBytes` | 结果文件路径、字节数、哈希、上下文哈希 |
| `workspace.read` | `path` | 文件 UTF-8 文本（≤256 KiB）、字节数、哈希 |
| `workspace.write` | `path`、`content`、`overwrite` | 写入路径、字节数、哈希 |
| `container.run` | `command` | runId、退出码、产物清单、校验结论、stdout/stderr 路径与尾部 |

- 结果一律写文件，只回传路径与元数据（ADR-006）；路径使用工作区相对路径，绝对路径不外传。
- 失败返回结构化错误码：`invalid_request`、`unknown_tool`、`denied`、`unauthorized`、`timeout`、`unreachable`、`too_large`、`db_error`、`protocol_error`，不含宿主堆栈与 DSN。
- 默认不自动重试。

### 数据库

- `db.query` 连接池单连接、`acquire_timeout` 15 秒、语句超时 30 秒、默认最多 10000 行。
- 只读双保险：连接串只读模式（SQLite `mode=ro`），事务层 PostgreSQL `BEGIN READ ONLY`、SQLite `PRAGMA query_only=ON`。
- 结果流式写 CSV，超过行数上限立即停止并回滚，标记 `truncated`。
- 连接声明在 `.ledger/connections.json`：`id`、`label`、`driver`、`readOnly`、`credentialRef`；DSN 只存钥匙串。

### 网络与模型

- `data.fetch` 只允许 `http`/`https`，方法 GET/POST/PUT/PATCH/DELETE/HEAD，响应流式落盘并在 `maxBytes` 处截断。
- 模型端点配置在 `.ledger/model.json`：`id`、`label`、`baseUrl`、`model`、`credentialRef`；API Key 只存钥匙串。
- SSE 增量解析 OpenAI 兼容的 `data:` 帧，处理 `content` 与 `tool_calls` 增量；单次请求上限 180 秒，整轮最多 12 步。

### 上下文装配（ADR-008 的部分实现）

- 默认发送 L0（系统提示、会话消息、任务意图）+ L1（工作区文件清单：名称、类型、大小）。
- L2 仅对 CSV 提供列名、行数、空值率，抽样上限 10000 行；XLSX / JSON schema 暂缓。
- L3 样本受项目策略约束：默认关闭，列白名单 + 敏感列名黑名单，每文件最多 5 行，公网端点需显式开启。
- L4 原始数据只通过显式 `model.infer` 逐次审批发送，且仅限本机/私网端点；会话装配永不包含原始数据。
- 每次模型调用向会话目录追加 `context.jsonl`：端点、模型、层级、文件数、字节数、上下文哈希、规则版本。
- 会话首次调用模型需审批 `(model.chat, endpointId, outboundWrite)`；选择“本项目永久允许”后不再逐次弹窗，但每次仍写入审计。

### 审批与策略

- `.ledger/policy.json` 保存 `grants`：`tool`、`target`、`category`、`created_at`。只支持三元组匹配，撤销即删除条目。
- 审批分两类：入站读取（`db.query`、`data.fetch` GET）与出站写入（`data.fetch` 写方法、`model.chat`、`model.infer`）。
- 审批卡片四项：做什么、对谁做、影响范围、能否撤销；三个动作：本次允许、本项目永久允许、拒绝。
- 拒绝后把结构化拒绝结果回给模型，允许它修正；连续拒绝计入步数上限。
- 审批等待不阻塞界面：命令发起后通过事件推送请求，`resolve_approval` 命令回填决定。

### 审计

- 每次工具调用追加会话目录的 `tool-calls.jsonl`：调用 id、工具、目标、类别、请求摘要与哈希（脱敏）、入站/出站字节、产物路径与哈希、审批结果与授权来源、开始/结束时间、`sessionId`、`runId`（非 `container.run` 调用为 `null`，运行调用回填实际 runId）。
- `container.run` 触发的运行与手动运行写同一份运行记录，对账结论随 `verification` 一并落盘。

### 落盘布局

```text
.ledger/
  policy.json            # 授权与上下文策略
  model.json             # 模型端点（无密钥）
  connections.json       # 数据库连接（无 DSN）
  tasks.json             # 由成功运行固化的可重复任务
  sessions/<session-id>/
    session.json         # transcript，原子写
    tool-calls.jsonl     # 工具审计
    context.jsonl        # 模型调用上下文清单
    artifacts/<call-id>/ # 工具产物
```

## 实现步骤

1. **类型与导出**
   - `ledger-core` 新增 `tools.rs`（工具类别、状态、审批、调用记录、列信息）、`conversation.rs`（角色、消息、工具调用、会话与摘要）、`settings.rs`（模型端点、连接、策略与授权）。
   - 更新 [export-types.rs](file:///Users/worldzhy/src/ledger/crates/ledger-core/src/bin/export-types.rs) 的 `TYPES`、`export_all`、`write_schema`，重新生成绑定。
   - 标记 `#[serde(default)]` 的字段只在需要兼容旧记录时使用；新结构不引入兼容垫片。

2. **新 crate `ledger-tools`**
   - `protocol.rs`：请求/响应、错误码、截断与产物元数据。
   - `policy.rs`：`.ledger/policy.json` 读写、授权匹配、永久允许/撤销、原子写。
   - `audit.rs`：`tool-calls.jsonl` 与 `context.jsonl` 追加。
   - `session.rs`：会话创建、加载、列表、消息追加、原子写 `session.json`。
   - 加入 workspace members 与依赖：`tokio`、`reqwest`（rustls、stream）、`sqlx`（runtime-tokio、TLS、any/postgres/sqlite）、`keyring`、`csv`、`sha2`、`uuid`、`chrono`、`futures-util`、`async-trait`。

3. **三个工具**
   - `tools/db.rs`：连接解析、只读事务、参数绑定、CSV 落盘、列 schema、行数与字节上限。
   - `tools/fetch.rs`：方法校验、请求头脱敏、流式响应落盘、状态码与大小截断。
   - `tools/model.rs`：OpenAI 兼容请求、SSE 解析、增量回调、工具调用聚合、`model.infer` 单次调用与结果落盘。
   - 每个工具返回统一 `ToolOutcome`，由调用层写审计。

4. **审批适配**
   - `ledger-tools` 定义 `ApprovalGate`、`EventSink`、`AgentEvent`。
   - `src-tauri` 增加 `approvals: Mutex<HashMap<String, oneshot::Sender<ApprovalDecision>>>` 与 `resolve_approval` 命令、`agent://*` 事件。
   - 永久允许由命令层写入 `.ledger/policy.json`，并回填授权来源。

5. **Agent 循环**
   - `agent.rs`：组装上下文 → 模型流式调用 → 聚合工具调用 → 审批 → 执行 → 回填工具消息 → 继续，最多 12 步。
   - `model.chat` 首次调用走审批；`model.infer` 不进入循环。
   - 失败与拒绝都作为消息回填，让模型修正；整轮失败写 `session.json` 并返回结构化错误。
   - 会话与工作区绑定：切换工作区时按当前工作区解析会话目录，拒绝路径穿越。

6. **Tauri 命令**
   - 会话：`list_sessions`、`create_session`、`load_session`、`send_message`、`resolve_approval`、`pending_approvals`。
   - 设置：`model_settings`、`save_model_settings`、`save_model_credential`、`test_model`、`connections`、`save_connection`、`delete_connection`、`test_connection`。
   - 策略：`project_policy`、`revoke_grant`。
   - 钥匙串服务名固定为 `ledger`，账户为 `credentialRef`，错误映射为可展示文案。

7. **界面**
   - 顶部增加「工作台 / 会话」切换，工作台保持现状。
   - 会话页：会话列表、消息流、流式文本、工具调用块、内联审批卡片、输入框。
   - 设置区：模型端点（base URL、模型、密钥、样本开关、测试）与数据库连接（新增、测试、删除）。
   - 审批卡片为持久块，不做 toast；结果、拒绝、失败都在原位展示。

8. **测试**
   - 单元：策略三元组匹配与撤销、审计追加、会话原子写与路径校验、SSE 帧解析与工具调用聚合、CSV 结果上限与列 schema、上下文清单与哈希。
   - SQLite 真实查询：临时库建表插入，验证只读事务拒绝写入、行数截断、CSV 产物。
   - 本地假 HTTP 服务：`data.fetch` 状态码与字节截断；模型 SSE 两段增量 + 一个工具调用。
   - 既有测试不受影响；不新增 Docker e2e（工具与容器无关）。

9. **文档**
   - ADR-007 追加 M4 实现说明：会话触发、审计落点、`ledger-tool` 桥接暂缓。
   - ADR-008 追加部分实现说明：L2 仅 CSV、L3 默认关闭。
   - backlog 第 1、5 条更新；新增“工具并发/取消/重试”暂缓项。

## 风险与暂缓

- `sqlx` Any 的类型映射与两类库差异较大，复杂类型可能退化为字符串；先保证只读查询可用。
- 钥匙串在无桌面会话的 Linux 上需要 Secret Service；错误需给出明确指引。
- `.ledger` 只读挂载使容器可读会话 transcript；与工作区数据同属一个信任边界，凭证永不写入。
- 模型输出写入工作区时只标注来源，不自动执行；执行仍走运行入口。
- 暂缓：容器内工具桥接、工具并发/取消、自动重试、预算、XLSX/JSON schema、模型适配器扩展、会话删除与重命名。

## 实现状态

与上面的设计完全一致，已落地：

- 新 crate `crates/ledger-tools`：`store`、`policy`、`config`、`credentials`、`session`、`audit`、`context`、`preview`、`tasks`、`tools/{workspace,db,fetch,model,run}`。
- 新 crate `crates/ledger-agent`：`AgentRuntime`（工具计划、审批、多步循环）、`TurnLocks`。
- `src-tauri`：`agent.rs`（事件与审批回填）、`conversation.rs`（会话、设置、连接、策略与显式 `model.infer` 命令）、`runner.rs`（`CommandRunner` 适配）。
- 前端：执行 / 会话两个视图，会话内联流式块、工具块、审批卡片、会话设置与项目授权撤销、显式模型分析入口；运行记录内联产物预览（表格/文本/二进制提示）与“固化为任务”，工作台列出可重复任务并支持重跑。
- 核心循环：`workspace.read/write` 只允许工作区内 UTF-8 文本，拒绝 `.ledger` 与 `.git`；`container.run` 每次审批、不可永久允许，默认离线，结果回填 `runId` 与产物清单。
- 运行前把 `ledger.checks.json` 复制到运行目录，运行后对复制件求值，结论写入 `RunRecord.verification`；规则错误与数据不符分开标记（ADR-009）。
- `model.infer` 只允许显式入口发起；会话循环内调用会被拒绝并记录审计。
- `model.infer` 发送前写 `context.jsonl`（层级 `L0+L4（显式 model.infer）`、内容哈希、字节数），产物 `inference.md` 头部标注来源、端点、模型、输入路径、上下文哈希与时间。
- 审计记录的开始时间在调用前采集，拒绝的 `model.infer` 同样写入 `tool-calls.jsonl`。
- 全局 HTTP 客户端关闭自动重定向：审批卡片展示的目标就是实际目标，3xx 作为响应状态交给模型判断。
- 工具响应带 `protocol` 版本；`data.fetch` 支持 `outputName`（仅会话产物目录内的扁平文件名）；`model.infer` 支持可选 `outputSchema`。
- 会话界面“发送清单”面板读取 `context.jsonl`，展示每次模型调用实际上送的内容层级与哈希。
- 审批 id 由宿主生成，未决审批按 `(会话 id, 审批 id)` 隔离；重开会话时通过 `pending_approvals` 恢复审批卡片。
- 永久授权目标绑定目的地指纹（端点 base URL / 连接 DSN 材料），改配置后旧授权失效；每次授权前重读 `.ledger/policy.json`，撤销即时生效。
- SSE 解析兼容 `\r\n\r\n` 与末尾无空行的事件；`data.fetch` 审批卡片展示请求体文件路径。
- 未实现项与风险条目保持一致：容器内工具桥接、工具并发/取消/重试。
- L3 样本已按 ADR-008 M4.1 落地：项目策略白名单 + 敏感列名黑名单、每文件最多 5 行、公网端点需显式开启；L4 收紧为仅本机/私网端点，公网一律拒绝。`context.jsonl` 记录每文件层级、列数、行数、样本行数与样本列名，不含样本值。

## 验证

```bash
cargo test -p ledger-core -p ledger-tools -p ledger-agent
cargo test -p ledger-engine
cargo clippy -p ledger-core -p ledger-engine -p ledger-tools -p ledger-agent -p ledger --all-targets
npm run types:generate
npm run check && npm run build
```

`crates/ledger-agent/tests/agent_loop.rs` 用本地 mock 的 OpenAI SSE 端点跑完整循环：首轮审批 `model.chat`、流式输出、模型发起 `db.query`、审批后写 CSV、永久授权落盘、审计与上下文清单齐全；另一个用例覆盖 `model.infer` 的上下文清单与产物标注。不需要真实网络或界面。

界面冒烟（可选，需自备端点）：配置本地 OpenAI 兼容端点 → 新建会话 → 首轮出现 `model.chat` 审批 → 允许后流式输出 → 模型发起 `db.query`（SQLite）→ 审批卡片四项完整 → 允许后结果块出现 → 选择永久允许后同目标不再弹窗 → 审计文件包含两条记录与授权来源。
