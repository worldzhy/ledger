# 018 平面契约命名、错误词汇与服务层收敛

- 状态：已接受
- **部分被取代：ADR-024**（决策一的 crate 角色后缀句——进程 crate 用 `-host` / `-worker`——以 ADR-024 的 crate 表为准；本 ADR 保留为历史文本）
- 日期：2026-11-26
- 相关：ADR-007、ADR-009、ADR-011、ADR-012、ADR-013、ADR-014、ADR-016
- 依据：`.trae/documents/reviews/2026-11-26-architecture-review.md`

## 背景

整体评审确认分层骨架成立，但存在四类结构问题：

1. 业务编排写在 Tauri command 内，`run_task` 与 `retry_analysis` 是同一流程的两份拷贝（`src-tauri/src/commands.rs#L206-L356`），运行门禁也在 `#L359-L405`。
2. 查询工作进程的 wire 类型放在领域 crate `ledger-core::data::worker`，与「跨进程协议不入领域 crate」的规则冲突；`WorkerError.code` 是 `String`，与 `ledger-codes::ErrorCode` 形成第二套拼写。
3. 同一格式的表格读取有三套实现：`ledger-batch` 的规范读取、`ledger-engine/src/checks.rs` 的 `load_csv`/`load_xlsx`/`load_json`、`ledger-tools/src/data/context.rs` 的剖析读取。
4. 连接模型存在平行定义：`ConnectionProfile`（`id`、`driver`）与 `Connection`（`connection_id`、`kind`、`created_at`），靠 `wire_connection` 手工映射并伪造 `created_at`。

本 ADR 只决定结构与命名，不决定具体重构步骤的先后之外的内容。

## 决策一：crate 命名规则与跨进程契约边界

命名规则一句话：**跨进程契约 crate 用 `<平面>-protocol`，进程 crate 用 `<平面>-host` 或 `<平面>-worker`，领域与能力 crate 不加角色后缀。**

据此执行：

| 现状 | 目标 | 说明 |
| --- | --- | --- |
| `crates/ledger-connector` | `crates/ledger-connector-protocol` | 连接器 wire 契约，依赖不新增 |
| `crates/ledger-query` | `crates/ledger-query-worker` | 查询工作进程实现（DuckDB） |
| — | `crates/ledger-query-protocol` | 新增：`WorkerRequest`、`WorkerResponse`、`WorkerEnvelope`、`WorkerError` |
| `crates/ledger-core/src/data/worker.rs` | 迁出 | `ledger-core` 不再导出任何 wire 类型 |

附加约束：

- `ledger-query-protocol` 与 `ledger-connector-protocol` 只依赖 `ledger-core` 与序列化库，不做 IO、不启动进程。
- 删除 `crates/ledger-tools/src/lib.rs#L9` 的 `pub use ledger_batch as batch` 兼容别名，消费方直接依赖 `ledger-batch`。
- 与这两个契约 crate 相关的 sidecar 查找、打包脚本、Tauri externalBin 配置必须在同一提交内同步。

## 决策二：错误词汇单枚举

`ledger-codes::ErrorCode` 是全仓唯一错误词汇，同时服务管道与命令层，不再拆第二套枚举。

- 新增三个码：`NotFound`、`Denied`、`UnknownTool`。
- 复用既有码：`InvalidRequest`（参数错误）、`Unauthorized`（凭证/认证失败）、`Timeout`、`Unreachable`、`TooLarge`、`ResourceNotFound`、`Internal`。
- 无专属码的工具错误按固定映射收敛：`Database`、`Protocol`、`Engine`、`Io`、`Json` 映射为 `Internal`；`Credential` 映射为 `Unauthorized`。映射必须是穷尽 `match`，新增变体时编译器强制表态。
- `ToolError::code()` 的 `&'static str` 返回值改为 `error_code() -> ErrorCode`；可重试性只由 `ErrorCode::retryable()` 决定，任何层不得另设布尔字段。
- `AppError` 改为 `{ code: ErrorCode, message: String }`，序列化时 `code` 用 `ErrorCode::as_str()`（大写），`retryable` 由 `code.retryable()` 派生，不再手写。
- 界面若需按码分支，只能比对生成的枚举，禁止比对字符串字面量。

## 决策三：移除独立应用服务层，run gate 与 snapshot 生命周期内聚到 `ledger-agent-runtime`

- 运行门禁（引擎与镜像检查、自检覆盖判定、`Execution` trait）、容器执行编排、快照恢复、快照磁盘用量、第一屏快照构建、staging 清理——全部合并进 `crates/ledger-agent-runtime` 的两个新模块：`run_gate` 与 `snapshot_lifecycle`。
- 依赖方向：`src-tauri` → `ledger-agent-runtime` + 其他按域直装；`ledger-agent-runtime` → `ledger-types` / `ledger-error-codes` / `ledger-workspace` 等。不再有 `ledger-app`、`ledger-run`、`ledger-snapshot` 中间层 crate。
- `Execution` trait（让 run gate 可在测试中注入而不依赖 Docker）和 `ContainerExecution` 实现在 `run_gate` 模块内。宿主直接构造 `ContainerExecution`，通过 `prepare` → 宿主拿 workspace lock → `run` 的三步执行。
- `snapshot_lifecycle` 模块暴露 `restore_snapshot`、`snapshot_usage`、`build_snapshot`、`cleanup_stale_staging` 四个独立函数，锁由宿主在调 mutating 函数之前拿。
- `src-tauri` 只保留：命令签名、参数到函数调用的映射、workspace lock 获取、`AppState` 装配、`CommandResult` 错误转换（`EngineError` → `ErrorCode` 映射在宿主侧完成，agent-runtime 不依赖 ErrorCode）。
- `execute_in_workspace` 的门禁逻辑直接通过 `ContainerExecution::prepare` → `::run` 两步达成，宿主在中间拿锁。

**2026-12-02 两轮修订**：原始决策引入单一 crate `ledger-app`，承载 run gate + snapshot orchestration 两个语义不同的域。发现命名别扭后拆为 `ledger-run` + `ledger-snapshot`。但两个新 crate 的实质代码量仅 ~150 行（全部是对 ledger-agent-runtime / ledger-workspace 的薄调用 + workspace lock 串行化），没有独立存在理由——agent-runtime 本来就是容器执行平面 + 生命周期管理的真源。最终决策：完全删除中间包装层，所有逻辑内聚回 agent-runtime，workspace lock 由宿主持有（agent-runtime 不应该持有宿主生命周期原语）。这一消除同时解决了命名模糊问题（找不到能精确描述"薄包装"的词）和职责不纯问题（中间层没有独立解决任何问题）。

## 决策四：表格读取单一真源 `ledger-table`

- 新增 `crates/ledger-table`：输入任意受支持格式（CSV、TSV、XLSX、XLS、JSON、JSONL、Parquet），输出规范表 `(Vec<ColumnSchema>, Vec<Row>)`。
- 坏行处理、行数上限、表头与 BOM 处理都是显式参数，不靠调用方各自实现。
- 同时提供剖析原语：行数、列唯一值数、`email`/`phone`/`date` 格式合法率；敏感列识别不进入本 crate，留在上下文装配侧。
- `ledger-batch` 收敛为 Parquet 批次写入、读取与摘要哈希，不再承担格式分派。
- `ledger-engine/src/checks.rs`、`ledger-tools/src/data/context.rs`、`ledger-query-worker`、diff 读取全部改为依赖 `ledger-table`。
- 不引入通用 `DataSource` trait 或插件注册表：格式集合是封闭的，用穷尽分派 + 策略参数表达即可。

## 决策五：连接模型收敛

不新增独立决策文本，随本 ADR 执行：`ConnectionProfile` 与 `Connection` 合并为唯一持久化模型；`DbDriver` 与 `ConnectionKind` 合并为唯一枚举；wire 侧若只需要子集，用显式投影函数，禁止靠填空字符串（`created_at: String::new()`）满足结构。

## 被否方案

| 方案 | 否决理由 |
| --- | --- |
| 服务层留在 `src-tauri` | 违反「Tauri 层仅做 IPC 适配」；编排无法单测，双份拷贝会继续增生 |
| 服务层下沉 `ledger-engine` | engine 不拥有任务与分析数据，职责变宽；四平面边界被模糊 |
| 契约后缀用 `-types` | 契约同时含版本常量、信封与错误映射，`-types` 语义偏窄 |
| 契约后缀用 `-contract` | 本仓无此前缀先例，与 `-host` 角色后缀无法组成一句话规则 |
| 只新增 `ledger-query-protocol`、不改现有名 | 连接器侧平面名与查询侧 `-protocol` 两套规则并存，违反命名唯一性 |
| 扩展 `ledger-batch` 承担格式读取 | 一个 crate 同时承担格式读取与批次存储，是重复实现的根源 |
| 管道与命令分两套错误枚举 | 同一失败出现两种拼写与两套可重试判断 |

## 跨宿主检验

- 改名不影响四平面职责：连接器宿主、查询工作进程、运行容器的边界与允许联网的约定不变。
- `ledger-query-protocol` 无 IO 依赖，可被控制面客户端与工作进程同时依赖；远程化时替换进程实现、契约不变（ADR-012）。
- `ledger-table` 只读本地文件，不联网、不持有凭证，可被控制面、查询工作进程与校验共用。
- 应用服务层不新增进程，不改变容器与 sidecar 生命周期。

## 影响

- `Cargo.toml`、`Cargo.lock`、`README.md` 仓库布局、`scripts/prepare-sidecar.mjs`、Tauri 打包配置需同步更新。
- 无数据迁移：项目未上线，`.ledger` 目录结构不变，仅错误码拼写与 crate 名变化。
- 每个 crate 改名必须与全部 `use` 路径在同一提交内完成，避免中间态编译失败。
- 前端 `CommandError.code` 的取值从 `invalid_input` 一类小写变为 `INVALID_REQUEST` 一类大写；界面当前只展示不分支，改动仅限类型与展示层。
