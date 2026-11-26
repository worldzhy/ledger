# 整体架构评审（2026-11-26，第 1 轮）

- 范围：`/Users/worldzhy/src/ledger`（10 个 Rust crate、src-tauri、src 前端）与 `/Users/worldzhy/src/ledger-website`
- 方法：只读扫描，结论逐条落到代码位置；未修改任何源码
- 基线：ADR-000 至 ADR-017、`project_memory.md` 的分层与契约规则

## 一、总体判断

分层骨架成立：依赖方向无环，四平面（控制面 / 连接器宿主 / 查询工作进程 / 运行容器）边界清楚，契约金线测试存在，CI 门禁完整（fmt、clippy -D warnings、cargo test、npm verify）。

问题集中在四处：

1. **没有应用服务层**，业务编排被写进 Tauri command；同一编排存在两份。
2. **跨进程契约的归属与错误词汇不统一**：query worker 协议放在领域 crate，错误码一处枚举、一处字符串。
3. **同一概念存在平行模型与多套读取实现**：连接模型两份，表格读取三套。
4. **体量失衡与巨型模块**：ledger-tools 占 Rust 代码约 41%，其中两个模块合计 3822 行；前端侧栏 924 行 / 37 个 props。

## 二、发现（按严重度）

### P1-1 缺少应用服务层，Tauri 层承载业务编排

证据：

- `src-tauri/src/commands.rs#L206-L273`（`run_task`）与 `#L278-L356`（`retry_analysis`）是同一流程的两份拷贝：读 config → 取 workspace → 查 task/analysis → 组 `RunRequest` → 执行 → 持 `workspace_lock` → `register_from_run`。
- 真正的运行门禁在 `#L359-L405`（`execute_in_workspace`）：引擎检查、自检覆盖判定、工作区锁、依赖缓存目录，全部写在 IPC 层。
- `src-tauri/src/commands.rs#L82-L129`（`set_workspace`）与 `#L107-L129`（`create_project`）重复项目列表维护逻辑。
- 对照规则：`ledger-agent` 只依赖 core + tools；Tauri 层只做 IPC 适配。

影响：新增一个入口（例如「按分析结果重跑并指定参数」）必须复制第三份编排；门禁逻辑无法被测试直接覆盖，只能通过 Tauri 命令间接测。

### P1-2 连接模型平行定义，并带占位字段

证据：

- UI/持久化模型 `ConnectionProfile`：`crates/ledger-core/src/settings.rs#L36-L47`，字段 `id`、`driver: DbDriver`。
- 连接器/工具模型 `Connection`：`crates/ledger-core/src/data/types.rs#L257-L266`，字段 `connection_id`、`kind: ConnectionKind`、`created_at`。
- 两者由 `wire_connection` 手工映射：`crates/ledger-tools/src/workspace/config.rs#L88-L104`，其中 `created_at: String::new()` 是必须伪造的占位值。
- `DbDriver`（settings.rs#L13）与 `ConnectionKind`（data/types.rs#L212）是一一对应的两套枚举。

影响：字段改名、新增驱动、新增连接属性都要改三处；`created_at` 使「非法状态不可表达」失效——线上契约里存在一个永远为空的时间字段。

### P1-3 查询工作进程契约放在领域 crate，错误码退化为 String

证据：

- `WorkerRequest` / `WorkerEnvelope` / `WorkerError` 定义在 `crates/ledger-core/src/data/worker.rs#L12-L89`，并经 `data/mod.rs` 的 `pub use worker::*` 与 `lib.rs` 的全局再导出进入领域命名空间。
- 对照规则：每个跨进程边界单独定义契约 crate；连接器侧已正确落在 `crates/ledger-connector`。
- `WorkerError.code` 是 `String`（worker.rs#L79-L82）；控制面侧 `ToolError::code()` 返回小写拼写（`crates/ledger-tools/src/error.rs#L54-L73`），而 `ErrorCode::as_str()` 返回大写下划线（`crates/ledger-codes/src/lib.rs#L82-L110`），`query_worker` 用 `ErrorCode::Timeout.to_string()` 生成 code（`crates/ledger-tools/src/data/query_worker.rs#L88-L96`）。
- ADR-012 明确「将来远程执行时契约不变」，契约的稳定性要求高于领域类型的稳定性。

影响：同一错误有三种拼写；查询工作进程这条边界无法在编译期保证错误码合法，也无法复用 `ErrorCode::retryable()`。

### P2-1 表格读取没有单一真源

证据：

- `crates/ledger-batch/src/lib.rs#L411-L493`：已按扩展名分派 CSV/TSV/XLSX/Parquet 的规范读取，返回 `ColumnSchema + Row`。
- `crates/ledger-engine/src/checks.rs#L442-L620`：另一套 `Table { headers, rows }`，自带 `load_csv` / `load_xlsx` / `load_json`，行宽不一致即失败，全部当字符串。
- `crates/ledger-tools/src/data/context.rs#L907-L1018`：第三套剖析读取（CSV/XLSX/JSON/JSONL），另有独立的行数上限与敏感列推断。
- `crates/ledger-tools/src/data/preview.rs`、`crates/ledger-query` 又各自经由 worker/batch 读取。

影响：同一文件的类型推断、坏行处理、BOM 处理、空值语义各写一套；新增格式要改 3 处以上；校验规则与上下文剖析对同一列可能得出不同结论。

### P2-2 巨型模块

证据：

- `crates/ledger-tools/src/data/context.rs` 共 2014 行（测试从 L1400 起），生产代码同时承担目录遍历（L173）、CSV/JSON 剖析（L907-L1018）、PDF/DOCX 解析（L551-L657）、敏感识别（L1202-L1369）、预算渲染与裁剪（L658-L890）。
- `crates/ledger-tools/src/data/analysis.rs` 共 1808 行（测试从 L933 起），同时承担注册落盘（L96）、输入校验（L561-L710）、预览（L723）、复核状态（L771）、清理（L441）。
- `crates/ledger-tools` 合计 16082 行，占 Rust 总量约 41%（其余最大 crate 为 connector-host 6803、engine 3490）。

影响：模块边界即职责边界被模糊化；重构或替换其中一项能力（例如换文档解析库）必须触碰与该能力无关的测试。

### P2-3 错误词汇在 UI 边界被抹平

证据：

- `src-tauri/src/error.rs#L54-L64`：`ToolError`、`EngineError` 全部经 `From<String>` 变成 `command_failed`，`retryable = false`。
- `ToolError::code()` 存在但未在这个转换中使用；全仓只有工具结果与测试用它。
- `src-tauri/src/commands.rs#L714-L725`：唯一的 `retryable = true` 出现在 `spawn_blocking` 失败，与业务可重试无关。
- 前端 `src/lib/api.ts#L85` 的 `isRetryable` 无任何调用点；`src/components/ui/error-notice.tsx#L64` 的「该操作可以重试」实际不会因业务错误出现。

影响：`CommandError` 的 `code` / `retryable` 是空转机制，界面无法区分「可重试的 READ_BUSY」与「不可重试的参数错误」。

### P2-4 前端侧栏是状态转发的汇聚点

证据：

- `src/features/conversation/context-side-panel.tsx#L51-L88`：单一组件 37 个 props，覆盖会话、数据源、连接、SQL、规则、任务六个领域的状态与回调。
- 同文件 `#L177`（SessionList）、`#L399`（DataSources）、`#L599`（ConnectionsGroup）、`#L771`（Rules）、`#L799`（SqlSection）是六个互不相关的面板。
- `src/features/conversation/conversation-view.tsx#L33-L71`：24 个 props，同时是会话、工作台、预览、运行、设置的总装配点。

影响：任一面板新增能力都要扩 props 链；侧栏无法独立测试；`TasksCard` 从 run 域反向 import 进 conversation 域（context-side-panel.tsx#L22）说明归属已经错位。

### P3-1 审计记录构造重复

`ToolCallRecord` 在 `crates/ledger-agent/src/lib.rs` 的 L484、L521、L591、L627、L663、L691、L788 共 7 处逐字段构造，字段集 20+。缺少构造器或 builder，新增字段时容易漏填（例如 L591-L613 的拒绝分支把时间戳写成同一时刻、类别硬编码 `OutboundWrite`）。

### P3-2 生成类型清单双份

`crates/ledger-core/src/bin/export-types.rs#L15-L122` 手写 `TYPES` 数组生成 barrel，`#L147-L256` 的 `export!` 又维护同一份清单；两处不一致会让 `index.ts` 漏导出而 `types:check` 不报错。

### P3-3 文档桶不符合约定

`.trae/documents/` 根目录堆放 8 个过程文档（`ui-refactor-plan.md`、`m3-*`、`m4-*`、`*-plan.md`、`logo-concepts.html`），与「根目录只放活跃入口文件，其余按 decisions/reviews/designs/specs/references 分桶」的约定冲突。

### P3-4 兼容别名

`crates/ledger-tools/src/lib.rs#L9` 的 `pub use ledger_batch as batch;` 为「既有消费方」保留第二入口；实际使用方只有 `analysis.rs#L887` 一处 `crate::batch::Row`，是纯历史包袱。

## 三、健康项（不建议改动）

- crate 依赖方向：tools → core/connector/batch，agent → core/tools，tauri 组合 engine/agent/tools，无环。
- 契约金线：`worker.rs`、`ledger-connector` 均有 wire 形状锁定测试；`ErrorCode` 有拼写唯一性与双向映射测试。
- `ledger-codes` 的枚举编译期 `retryable()` 设计正确，问题只在未被上层贯通。
- 连接器宿主的路径限制（`paths.rs`）、空注册表拒绝启动（`registry.rs`）、按连接串行与 READ_BUSY（`server.rs`）实现符合 ADR。
- `ledger-core` 保持纯领域（仅 `export-types` 二进制使用 `std::fs`），无平台/UI 逻辑泄漏。
- 前端所有 Tauri 调用都经 `src/lib/api.ts`，无组件直接 `invoke`。
- 官网 `ledger-website` 自包含、i18n 结构化，与桌面端构建目标不同，**不建议**抽取共享组件包，只对齐颜色/字号 token。

## 四、需要拍板的决策点

| 编号 | 决策 | 选项 | 影响面 |
| --- | --- | --- | --- |
| D1 | 应用服务层落点 | A. 新增 `crates/ledger-app`（应用服务，依赖 core/engine/tools），Tauri 只做参数映射与事件转发；B. 把运行/任务编排下沉到 `ledger-engine`；C. 在 src-tauri 内拆出 `service` 模块 | A 最干净、可测；B 让 engine 承担它不拥有的任务/分析数据；C 仍然把服务层留在 IPC crate 内 |
| D2 | 跨进程契约 | A. 新建 `crates/ledger-query-contract`（`WorkerRequest/Envelope/Error`，错误码用 `ledger_codes::ErrorCode`）；B. 保留在 `ledger-core` 只把 `code` 换成枚举 | A 符合「一边界一契约 crate」，远程化时契约可独立演进；B 改动小但违反既有规则 |
| D3 | 表格读取单一真源 | A. 扩展 `ledger-batch` 为通用表格读层（Parquet + CSV/TSV/XLSX/JSON，坏行策略作为参数）；B. 新建 `ledger-table` 只做读取，batch 复用它 | A 不新增 crate、复用面最大；B 职责更纯，但 batch 与 table 会形成双向概念依赖 |
| D4 | ledger-tools 拆分粒度 | A. 只拆子模块（context → profile/sample/render/document；analysis → register/validate/review）；B. 按域拆 crate（context、analysis 独立） | A 保留 crate 级依赖方向不变；B 需重新定义谁依赖谁，且 context 是模型唯一数据出口，独立有合规价值 |
| D5 | 错误贯通 | A. `AppError` 直接承载 `ErrorCode` + `retryable`，`ToolError` 增加 `error_code()`；B. 维持字符串码，前端按前缀判断 | A 让可重试语义真正到达界面；B 保留现有空转机制 |
| D6 | 前端侧栏 | A. 按 section 拆文件，状态收敛为 `useConversationSidebar`；B. 维持单文件，仅抽子组件 | A 消除 37 props 链；B 改动小但结构问题不解决 |

## 五、建议执行顺序（待决策后）

1. D2 + D5：先统一契约与错误词汇，后续改动才不会反复改线形状。
2. D1：抽出应用服务层，消除 `run_task` / `retry_analysis` 双份编排。
3. D3：合并表格读取，再据结果精简 `context.rs` 与 `checks.rs`。
4. D6 + P3-1/2/3：前端拆栏、记录构造器、导出清单单一化、文档归档。

## 六、置信度

- P1-1、P1-2、P1-3、P2-1、P2-3：定论（有直接代码证据）。
- P2-2、P2-4、P3-*：定论（结构证据），但拆分方案属建议。
- 「合并后 context.rs / checks.rs 能缩减多少」：推测，需实际改动后统计。
