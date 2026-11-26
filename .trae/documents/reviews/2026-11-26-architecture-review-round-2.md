# 整体架构评审（2026-11-26，第 2 轮）

- 范围：`/Users/worldzhy/src/ledger`（workspace 13 个成员：12 个 crate 与 src-tauri，另有 src 前端）与 `/Users/worldzhy/src/ledger-website`
- 基线：`dev` 分支 `d3e6699`，工作树干净
- 方法：只读扫描，结论逐条落到代码位置；未修改任何源码
- 复核：每条结论均二次读码并重新计数，修正项已在正文标注（2026-11-26 第二次扫描）
- 前序：第 1 轮报告见 [architecture-review.md](./2026-11-26-architecture-review.md)，对应 ADR-018

## 一、总体判断

第 1 轮的十项发现均有对应改动（其中 P2-3 只部分收口）：应用服务层 `ledger-app`、查询契约 `ledger-query-protocol`、表格读取单一真源 `ledger-table`、连接模型收敛、错误词汇单枚举（`ledger-codes`）、侧栏与 Inspector 拆分、审计记录构造器、导出清单单一化、文档分桶。依赖方向无环，四平面边界与契约金线测试保持有效。

本轮**没有发现 P1 级问题**。残留问题集中在五处：

1. **容器执行入口的契约与错误语义**：`CommandRunner` 携带的工作区参数被唯一实现丢弃；运行门禁的错误码在桥接时被降级为 `INTERNAL`。
2. **运行与分析注册分属两个临界区**，锁在中间已经释放。
3. **错误词汇在领域层与持久化记录上再次退化为字符串**，`ErrorCode` 也没有进入前端类型，界面只取 `message`。
4. **数据面编排存在两套入口**（工作台点击与智能体工具），前置解析逻辑各写一份。
5. **IPC 命令面仍然手写**，已出现前后端参数静默漂移；`ledger-app` 只兑现了 ADR-018 决策三的一部分。

## 二、第 1 轮收口状态

| 上轮编号 | 状态 | 证据 |
| --- | --- | --- |
| P1-1 应用服务层 | 已收口 | `crates/ledger-app/src/run.rs#L48-L140`；`run_task`/`retry_analysis` 已薄化为同一入口 |
| P1-2 连接模型平行定义 | 已收口 | `crates/ledger-core/src/data/types.rs#L257`；`ConnectionProfile`/`DbDriver` 已删除 |
| P1-3 查询契约入领域 crate | 已收口 | `crates/ledger-query-protocol/src/lib.rs`；`WorkerError.code` 已是 `ErrorCode` |
| P2-1 表格读取三套 | 已收口 | `crates/ledger-engine/src/checks.rs#L441-L456` 与 `crates/ledger-tools/src/data/context/` 均走 `ledger_table` |
| P2-2 巨型模块 | 已收口 | `data/context/{scan,render,redact,document}`、`data/analysis/{store,register,validate,preview,review}` |
| P2-3 错误词汇被抹平 | **部分收口** | `AppError` 已结构化（`src-tauri/src/error.rs#L40-L48`），但界面仅 `App.tsx` 消费 code/retryable |
| P2-4 前端侧栏 37 props | 已收口 | `src/features/conversation/sidebar/index.tsx#L11-L27` 按域分组；Inspector 已独立 |
| P3-1 审计记录重复构造 | 已收口 | `ToolCallRecord::start().request().authorized().settle()` |
| P3-2 生成类型清单双份 | 已收口 | `crates/ledger-core/src/bin/export-types.rs` 由单一导出表派生 |
| P3-3/P3-4 文档与别名 | 已收口 | 文档已分桶；`pub use ledger_batch as batch` 已删除 |

## 三、本轮发现

### P2-1 容器执行入口存在死参数，门禁错误码被降级（复核修正）

复核修正：初稿写的「门禁与执行的工作区不同源」不成立。`RunService::execute`（`crates/ledger-app/src/run.rs#L65-L103`）完全不读 `self.workspace`，门禁只涉及引擎、镜像、自检与依赖缓存，这四项都是宿主级状态，与工作区无关；实际执行以 `request.workspace` 为准（`crates/ledger-engine/src/execute.rs#L42`），因此当前不存在跨项目执行。保留的部分是两个独立事实：

证据：

- `crates/ledger-tools/src/tools/run.rs#L23-L25` 的 `CommandRunner::execute(workspace, request)` 明确携带工作区，同文件 `#L132-L143` 还同时设置 `request.workspace` 并传入 `&ctx.workspace`；`src-tauri/src/runner.rs#L19-L36` 把 `_workspace` 丢弃。该参数没有任何读取方，是纯粹的死参数。
- 错误语义确实被抹平：`crates/ledger-app/src/run.rs#L79-L83` 的环境门禁失败是 `InvalidRequest`，经 `src-tauri/src/runner.rs#L33` 的 `ToolError::Engine` 映射为 `Internal`（`crates/ledger-tools/src/error.rs#L68`）。`container.run` 只走 `execute`，所以受影响的是门禁与执行失败的错误码，不是 `not_found`。

影响：模型与界面无法区分「需要先准备环境」与「内部故障」，重试语义随之失效；接口上存在一个被忽略的参数，后续实现者会误以为它决定执行位置。

### P2-2 运行与分析注册不在同一临界区

证据：

- `crates/ledger-app/src/run.rs#L65-L103` 的 `execute` 获取并释放工作区锁。
- 同文件 `#L123-L133`：`start` 先调用 `execute`，再重新加锁调用 `register`。
- `crates/ledger-tools/src/data/analysis/register.rs#L225-L259` 从工作区读取声明的结果与证据文件；`validate.rs#L106-L130` 会对带哈希的输入做校验。

影响：两次加锁之间另一个运行、快照恢复或清理可以改动工作区；注册可能读到被替换的文件而把一次合法运行标记为失败。当前哈希校验把后果限制为「误判失败」，但「一次运行及其注册是原子的」没有被代码保证。

### P2-3 错误词汇在领域层与持久化记录上再次退化为字符串

证据：

- `crates/ledger-core/src/data/types.rs#L476`、`#L557`、`#L735`：`QueryRecord`、`DiffRecord`、`AnalysisRecord` 的 `error_code` 都是 `Option<String>`。
- `crates/ledger-tools/src/data/query.rs#L29-L52` 与 `crates/ledger-tools/src/data/diff.rs#L26-L45` 各自定义 `AttemptError { code: String }`；同名结构两份，第三份 `AnalysisFailure` 用的是 `ErrorCode`（`data/analysis/mod.rs#L31-L39`）。
- `crates/ledger-core/src/tools.rs#L140-L145` 的 `ToolResult.error_code` 也是 `Option<String>`；`crates/ledger-tools/src/tools/run.rs#L148-L163` 直接写入 `"timeout"`、`"exit_code"` 两个不属于 `ErrorCode` 拼写的值。
- 前端没有 `ErrorCode` 生成类型（`src/lib/generated/index.ts` 无该导出），`src/lib/api.ts#L53` 的 `code?: string` 无法按 ADR-018 决策二「只比对生成的枚举」执行。
- 全部 43 处 `errorMessage(...)` 调用只保留消息（复核计数：初稿记为 44，含函数声明本身）；`commandError` 仅 `src/App.tsx#L38` 与 `#L59` 两处使用，是唯一消费结构化错误的界面。

影响：同一个失败在 wire、记录、工具结果、界面四处有四种承载方式；持久化记录里的码无编译期保证，`container.run` 的自造码无法被 `ErrorCode::retryable()` 或前端枚举消费。

### P2-4 数据面编排两套入口，前置解析重复且已出现文案分叉

证据：

- 工作台：`crates/ledger-tools/src/data/workbench.rs#L52-L88` 自行完成「解析连接 → 读目录 → 定位资源 → 载入水位 → 取凭证」。
- 智能体工具：`crates/ledger-tools/src/tools/data.rs#L26-L60` 与 `tools/data/extract.rs#L166-L190` 再实现同一组步骤（`load_connection`、`catalog_resource`、`stored_cursor`、`auth_for`）。
- 同一缺失场景文案已经不同：工作台为 `"catalog is missing; discover the connection first"`，工具为 `"catalog is missing; run data.discover first"`。

影响：目录校验、水位语义、凭证解析与错误码各有两个修改点；新增连接类型或调整资源定位规则必须同时改两处，测试也只覆盖各自路径。

### P2-5 IPC 命令面手写，前后端参数已静默漂移

证据：

- 前端对 `list_sessions`、`create_session`、`load_session`、`context_records`、`send_message` 传入 `scope`（`src/lib/api.ts#L113-L129`），对 `import_workspace_file`、`workspace_data_files`、`read_artifact`、`list_tasks`、`data_diffs`、`data_preview_diff`、`connections` 等传入 `scope/sessionId`（`#L92-L94`、`#L98-L100`、`#L142-L147`、`#L162-L181`）；对应后端命令签名里没有这些参数（`src-tauri/src/conversation.rs#L15-L32`、`src-tauri/src/commands.rs#L173-L192`、`src-tauri/src/connections.rs#L12-L18`）。
- Tauri 的 `invoke` 参数类型由手写 `api.ts` 描述，Rust 侧命令签名变化不会使 `tsc` 失败；仓库内没有命令面契约测试。
- 多余参数在运行时被忽略（而非报错）属于按 serde 默认行为的推断：命令宏没有开启 `deny_unknown_fields`，但本轮未在运行中的应用里实测。

影响：参数集合的「真源」实际是两份，而且已经不一致；这类漂移只能靠人工发现。它是本轮 `SessionScope` 残留（见 P3-1）能长期存在的原因。

### P2-6 `ledger-tools` 同时承担能力实现与控制面数据编排

证据：

- `crates/ledger-tools` 15564 行源码（含测试），占 Rust 总量 37781 行的约 41%（其余最大为 connector-host 6800、engine 3364）。
- 内部实际分三层：`workspace/`（会话、凭证、策略、存储，1819 行）、`data/`（抽取、查询、diff、分析、上下文，3233 行）、`tools/`（工具注册与执行，3219 行）。
- 对外 `lib.rs#L8-L16` 用一个 facade 把两层平铺导出，调用方无法从 crate 边界看出「能力基础设施」与「数据面编排」的区别。

影响：数据面的契约（记录、批次、diff、分析）与控制面的工具/审批模型共享一个 crate，任一方的依赖增长都会抬高另一方的编译与审查面；体型最大的 crate 也正是改动最频繁的区域。

### P2-7 `ledger-agent` 仍是单文件，单函数 312 行

证据：

- `crates/ledger-agent/src/lib.rs` 共 913 行（测试从 L820 起），`send_turn` 从 L135 到 L446。
- 同一文件内混有上下文装配、模型请求、审批、工具编排、审计、会话落盘；`run_tool_call`（L549-L658）中有四段形状相同、仅类别与来源不同的「构造记录 → 落审计 → 返回」。

影响：模型回合是最高风险路径，但没有模块边界可供单测或替换；新增一种工具结果或事件都必须在这个文件里改。

### P2-8 连接器重复原语

证据：

- `label(LogicalType)` 在 `postgres.rs#L538`、`sqlite.rs#L466`、`snowflake.rs#L781` 三份内容完全相同（逐字节一致），而 `ledger_core::LogicalType::label()`（`data/types.rs#L45`）已经存在同样的映射。
- `quote` 在三个 SQL 连接器中相同（`postgres.rs#L534`、`sqlite.rs#L462`、`snowflake.rs#L777`）。
- `require_read_only` 在 `http.rs#L658` 与 `s3.rs#L438` 完全相同。

影响：类型标签或标识符转义口径调整时要在多处同步；三份 `label` 与领域层已有的方法形成平行实现。

### P3-1 `SessionScope` 单变体残留贯穿三层

证据：

- `crates/ledger-core/src/conversation.rs#L28-L35` 定义只有一个变体 `Project` 的枚举，并在 `ConversationSession`（#L61）与 `ConversationSummary`（#L76）上持久化。
- `src-tauri/src/workspace.rs#L10-L32` 的 `project` 与 `resolve` 函数体相同，注释承认保留只为「签名稳定」。
- 前端 `SessionRef`（`src/lib/api.ts#L45-L50`）随所有会话与数据命令传递，后端不接收。

影响：这是一个「保留但没有语义」的抽象，违反「非法状态不可表达」——接口允许表达项目之外的作用域，实现却不存在。

### P3-2 死命令 `run_command`

证据：`src-tauri/src/commands.rs#L195-L203` 注册于 `src-tauri/src/lib.rs#L117`，前端仅 `src/lib/api.ts#L95` 定义 `api.run`，全仓无调用方。

影响：存在一条绕过任务与分析注册的直接执行路径，只差一个前端调用就能触发；同时增加命令面理解成本。

### P3-3 ADR-018 决策三只兑现一部分

证据：ADR-018#L51 规定 `ledger-app` 承载「任务运行编排、分析结果注册、运行门禁、快照与恢复编排、项目切换后的清理」。当前 `crates/ledger-app` 只有 `error.rs` 与 `run.rs`（357 行，含测试）；快照恢复仍在 `src-tauri/src/commands.rs#L431-L457`，项目切换清理仍在 `#L82-L105`，`build_snapshot`（`#L472-L517`）仍在 IPC 层聚合引擎、镜像与运行记录。

影响：ADR 已接受的边界没有落地，「Tauri 只做参数映射与事件转发」的判定标准无法执行。

### P3-4 项目切换与在途回合没有互斥

证据：`src/App.tsx#L69` 的 `disabled = busy !== null` 只覆盖 App 级操作；会话回合的忙碌状态在 `useConversation` 内部，`conversation-view.tsx#L169-L176` 的项目选择器仍可切换。后端在途回合继续使用回合开始时装配的 `ToolContext.workspace`（`crates/ledger-agent/src/lib.rs#L141-L191`）。

影响：切换后界面按新项目重挂载（`src/App.tsx#L104`），在途回合仍向旧项目会话写事件与记录，用户看到的状态与磁盘事实短暂分离。不影响数据正确性，但属于可观察的一致性缺口。

### P3-5 前端无自动化测试，CI 无前端测试步骤

证据：`src` 下无 `*.test.*` / `*.spec.*`；`.github/workflows/verify.yml` 的前端步骤为 `npm run verify`，即 `tsc --noEmit` + `prettier --check` + `types:check`。

影响：复核面板、数据工作台、审批卡这些有状态交互只靠手工验证；P2-5 的命令参数漂移也属于同一缺口（缺少任何会失败的自动检查）。

### P3-6 少量重复包装

- `src-tauri/src/commands.rs#L556-L564` 与 `crates/ledger-app/src/run.rs#L241-L249` 各有一份 `blocking`。
- 项目列表变更在 `set_workspace`（`commands.rs#L96-L100`）与 `create_project`（`#L122-L126`）各写一遍。

## 四、健康项（不建议改动）

- crate 依赖方向无环：`tools → core/codes/connector-protocol/query-protocol/batch/table`，`agent → core/tools`，`app → core/engine/tools`，`tauri` 组合。
- 两个跨进程 wire 边界（连接器宿主、查询工作进程）各有独立契约 crate，且都有 wire 形状金线测试（`ledger-query-protocol/src/lib.rs#L92-L147`；`ledger-connector-protocol/src/protocol.rs#L521`）。运行容器边界是命令行调用，不需要 wire crate。
- `ledger-codes` 的拼写唯一性、双向映射与 `retryable()` 测试齐全。
- 连接器宿主的路径限制、空注册表拒绝启动、按连接串行与 `READ_BUSY` 均符合 ADR。
- `ledger-table` 已成为唯一表格读取入口，`ledger-batch` 收敛为 Parquet 批次层。
- 前端所有 Tauri 调用均经 `src/lib/api.ts`，无组件直接 `invoke`。
- 官网 `ledger-website` 自包含（本轮复核：无跨仓源码引用，仅一个下载链接），与桌面端构建目标不同，仍不建议抽共享组件包。

## 五、需要拍板的决策点

| 编号 | 决策 | 选项 | 影响面 |
| --- | --- | --- | --- |
| D1 | 容器执行入口的契约 | A. `CommandRunner` 去掉工作区参数，执行只认 `RunRequest.workspace`，并把 `ledger_app::Error` 原码透传为 `ToolError`；B. 保留参数，`EngineRunner` 用传入工作区构造 `RunService` 并透传错误码；C. 只修错误码 | A 消除误导参数，接口最小；B 让门禁与执行同源；C 只治错误语义 |
| D2 | 运行与注册的原子性 | A. 一次持锁完成执行与注册；B. 维持现状，注册失败即标记失败 | A 消除 TOCTOU；B 不改接口，接受误判失败 |
| D3 | 错误词汇的领域层表达 | A. 记录改用 `Option<ErrorCode>` 并生成前端枚举，删除两份 `AttemptError`；B. 保留字符串，只在写入处断言可解析；C. 只修 `container.run` 的自造码 | A 最彻底但与持久化契约同步变更；B 改动小、仍是两套；C 只治表面 |
| D4 | 数据面编排合并 | A. 抽出共享的「连接目录/水位/凭证/客户端」解析服务，工作台与工具只传 `Initiator`；B. 保留两条入口 | A 消除双修改点；B 维持现状 |
| D5 | `ledger-tools` 边界 | A. 抽出 `ledger-data`（数据面编排）与 `ledger-tools`（能力与工具）；B. 保持单 crate，仅靠内部模块分层 | A 让 crate 边界表达真实职责；B 无迁移动作 |
| D6 | IPC 命令面契约 | A. 移除死参数并补一条命令面契约测试（命令签名 ↔ 前端调用）；B. 保持手写 | A 让漂移可失败；B 继续人工发现 |

## 六、置信度

- P2-1 的死参数与错误码降级、P2-2 至 P2-4、P2-7、P2-8、P3-1 至 P3-3：定论（有直接代码证据）。
- P2-5 的前后端参数不一致：定论；「多余参数在运行时被静默忽略」：推测（serde 默认行为，未实测）。
- P2-6、P3-4、P3-5：定论（结构证据与计数）；对应拆分或加固方案属建议。
- 「当前在途切项目是否会真实发生」：推测，取决于用户操作；代码未阻止。
- 「合并后各模块能缩减多少」：推测，需实际改动后统计。

## 七、建议顺序（待决策后）

1. D1 + D2：先修正执行入口的错误语义与运行/注册原子性。
2. D3 + D6：统一领域层错误词汇并让命令面漂移可检测，后续改动才不会反复改线形状。
3. D4 + D5：合并数据面编排入口，再据结果评估是否抽 `ledger-data`。
4. P2-7 + P3-1/P3-2/P3-6：拆分智能体模块，清理单变体作用域、死命令与重复包装。
