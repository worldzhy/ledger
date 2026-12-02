# Expert Review — Round 18：全 crate 命名一致性专项

- **Round**: 18（前一轮 [expert-review-2026-12-02-round17.md](expert-review-2026-12-02-round17.md)，crate 边界整洁度）
- **Scope**: `workspace`（未点名模块）；重点为命名一致性，兼带取证发现的代码内容规则问题
- **日期**: 2026-12-02
- **性质**: 只读评审；本报告不改代码、不改 backlog、不建迁移

## §1 锚点

| 字段 | 值 |
|---|---|
| 分支 | `dev` ✓（非 main） |
| HEAD | `a22fe6c` |
| 工作树 dirty | 18 项：`.trae/documents/decisions/018-...md`、`Cargo.lock`、`Cargo.toml`、`crates/ledger-agent-runtime/src/{error,lib}.rs`、`crates/ledger-app/**`（6 个文件全部删除）、`crates/ledger-workspace/Cargo.toml`、`src-tauri/Cargo.toml`、`src-tauri/src/{commands,error,runner}.rs`、未跟踪 `crates/ledger-agent-runtime/src/{run_gate,snapshot_lifecycle}.rs` 与 round17 报告 |
| 评审开始 | 2026-12-02 18:20 CST（会话时钟） |
| 评审结束 | 2026-12-02 18:52 CST |
| 并行会话 | `ledger-app` 删除、`ledger-agent-runtime` 新增 `run_gate` / `snapshot_lifecycle` 在途；涉及这两个 crate 的命名结论标 **provisional** |

**环境断言**：本报告所有计数命令均在上述 HEAD + dirty 工作树上执行；`cargo` 不在 PATH，使用 `~/.cargo/bin/cargo`。

## §2 范围与方法

**解析出的范围**：单仓工作区 `/Users/worldzhy/src/ledger`，`cargo metadata --no-deps` 实测 19 个 package：

```
ledger (src-tauri)
ledger-agent-context / ledger-agent-runtime / ledger-agent-tools
ledger-connector-client / ledger-connector-protocol / ledger-connector-runtime
ledger-db / ledger-error-codes / ledger-file-reader / ledger-oauth
ledger-parquet-catalog / ledger-parquet-io / ledger-settings
ledger-tabular-client / ledger-tabular-engine / ledger-tabular-protocol
ledger-types / ledger-workspace
```

- 命令：`~/.cargo/bin/cargo metadata --no-deps --format-version 1`（包名与 target kind）
- 命名基线：ADR-018（平面契约命名/错误词汇）、ADR-023（data→orchestration）、ADR-024（crate 重组）、ADR-025（workspace→project_dir）、ADR-028（任务单向性与术语）、ADR-030（Apply 作废、Deliver 唯一）
- 方法：4 路只读并行分区（crate/模块、跨边界词汇、wire 契约、工具分层）+ 主会话逐条 grep/Read 复算 + 1 路独立反驳代理尝试推翻 P1
- **披露**：4 路并行代理首轮只返回浅层片段，未产出可采信结论；本报告全部 finding 由主会话重新取证。反驳轮由同基础模型、无共享上下文的代理执行，属**部分独立**。
- 取证级别：全部 finding 为 `executed`（有 grep/Read/命令输出）或 `static`（逐行读码）；无 `inferred` 结论。

**明确排除**：第三方 crate 内部结构、前端视觉/交互质量、测试用例业务正确性（只审命名）、运行时行为、`/Users/worldzhy/src/ledger-website`。

## §3 结论摘要与维度评分

| 维度 | 评分（1–5） | 说明 |
|---|---|---|
| 命名唯一性（同一值一种拼法） | 2/5 | `dataset` 三种拼法、哈希字段两套命名、`DataError`/`BatchError`/`EngineError` 旧名残留 |
| crate/模块边界命名 | 2/5 | crate 角色后缀规则自相矛盾；模块路径口吃；`workspace` 模块与 crate 撞名 |
| wire 契约命名 | 2/5 | 72 个 IPC 命令两套命名方向；工具命名空间 `db.*` 与 `data.*` 分裂 |
| 工具分层命名 | 2/5 | primitive/business 六分类混轴；`template` 为空模块；`orchestration` 残留 |
| 命名治理（ADR 一致性） | 2/5 | ADR-018 未标 supersede 却被 ADR-024 覆盖；ADR-024 状态仍写「未实施」 |
| 已有改名落地 | 4/5 | ADR-025 值维度改名基本落地；`workspace.read/write` 已全改 `project.*` |

**结论**：命名问题不是零星笔误，而是**四层系统性分裂**——crate 角色层（-runtime/-engine/-host/-worker）、领域词汇层（dataset/DataSet、worker/engine）、wire 契约层（动词/名词顺序、命名空间）、文档治理层（ADR 互相矛盾）。其中 R18-01、R18-02 是根因级问题；其余多为同一根因的下游表现。

## §4 P0

无。命名问题不构成任意用户可达的数据/权限风险。

## §5 P1

### R18-01　`dataset` 概念存在三种拼法，横跨 Rust 类型、函数、模块与 TS 生成物

- **仓**: `crates/ledger-types`、`crates/ledger-parquet-catalog`、`crates/ledger-workspace`
- **severity**: P1（命名契约破坏；同一值多种拼法）
- **暴露面**: source + artifact（`DataSetRef` 是 `#[derive(TS, JsonSchema)]` 的跨语言类型，生成 `src/lib/generated/DataSetRef.ts` 与 `schemas/DataSetRef.json`）
- **可达性**: 所有数据面调用方 + 前端类型消费方
- **可利用性**: N/A（可维护性/正确性）

**证据**：

| 拼法 | 位置 |
|---|---|
| `DataSetRef`（CamelCase 拆成 Data+Set） | `crates/ledger-types/src/data/types/extraction.rs:91` |
| `DatasetHasher`（Dataset 单词） | `crates/ledger-types/src/data/hash.rs:137` |
| `resolve_data_set_ref`（snake_case 跟随类型名） | `crates/ledger-parquet-catalog/src/resolve.rs:43` |
| `dataset` 模块 | `crates/ledger-workspace/src/lib.rs:15` |
| `InputPort::Dataset { dataset: DataSetRef }`（同字段内两种拼法） | `crates/ledger-types/src/data/types/dag.rs:343` |

**计数**：

```
grep -rn "DataSetRef" crates src-tauri src/lib --include='*.rs' --include='*.ts' | wc -l
→ 162
grep -rn "\bDataset\b" crates --include='*.rs' | wc -l
→ 29
```

**判断**：`DataSet` 不是英文单词的标准拆写；同一文件树里 `DatasetHasher` 已使用正确拼法，说明不是有意约定。ADR-013 首次使用 `DataSetRef` 时未给任何理由；同 enum 的 `WorkspaceFile` 已按 ADR-025 改为 `ProjectFile`（`extraction.rs:97`），说明该类型改过名而 `DataSetRef` 被遗漏。系统未上线，wire 载荷按 `kind` 取值（`extractionBatch` 等）判别，不含类型名，改名无外部兼容负担。

**修复方向**：统一为 `Dataset` 一个词——`DatasetRef`、`DatasetHasher`、`resolve_dataset_ref`、模块 `dataset` 保持不变；同步重跑 `npm run types:generate` 更新 TS/JSON Schema。属**纯重命名**，不得夹带行为变更。

---

### R18-02　crate 角色后缀规则存在两个都标「已接受」的 ADR，同一角色三种后缀

- **仓**: 根 `Cargo.toml`、`crates/ledger-connector-runtime`、`crates/ledger-tabular-engine`、`crates/ledger-agent-runtime`
- **severity**: P1（命名契约自相矛盾；每个新 crate 的命名都无唯一依据）
- **暴露面**: source + build
- **可达性**: build-time / 所有后续 crate 命名决策
- **可利用性**: N/A
- **状态**: **provisional**（ADR-018 正在工作树中修改）

**证据**：

- ADR-018 `:21` 原文：

  > 跨进程契约 crate 用 `<平面>-protocol`，进程 crate 用 `<平面>-host` 或 `<平面>-worker`，领域与能力 crate 不加角色后缀。

- ADR-024 `:39-40` 却把两个进程 crate 命名为 `ledger-connector-runtime`（原 connector-host）与 `ledger-tabular-engine`（原 query-worker）。
- ADR-024 `:3` 状态仍是「已接受（设计定稿，未实施）」、`:81` 仍写「迁移顺序（未启动）」，但 crate 实际已按该表落地——文档状态与代码事实相反。
- `cargo metadata` 实测有 bin target 的只有 `ledger`（宿主）、`ledger-connector-runtime`、`ledger-tabular-engine`；`ledger-agent-runtime` 只有 lib target。

**结论**：同一个「进程 crate」角色同时出现 `-runtime` 与 `-engine`；而 `-runtime` 又用于库 crate `ledger-agent-runtime`——**一个后缀承担两种角色，一个角色拥有两种后缀**。这不是决策真空，而是 ADR-018 的规则句未被 ADR-024 显式取代，两份命名契约同时有效。

**修复方向**（决策点，不代决）：二选一并写 ADR 收口——
1. 回归 ADR-018：进程 crate 统一 `-worker`/`-host`，库 crate 去掉 `-runtime`；
2. 追认 ADR-024：明确「进程 crate 用 `-runtime`/`-engine`，库 crate 不用角色后缀」，并在 ADR-018 标注 `superseded by ADR-024`，同时修正 ADR-024 状态为「已实施」。

## §6 P2

### R18-03　tabular 平面的角色词分裂：wire 类型叫 Worker，进程 crate 叫 Engine，文档叫 query worker

- **仓**: `crates/ledger-tabular-protocol`、`crates/ledger-tabular-client`、`crates/ledger-tabular-engine`
- **severity**: P2（按反驳轮收窄：协议角色与实现 crate 不在同一命名轴，但与文档/环境变量混用后仍造成检索歧义）
- **证据**：
  - wire 类型：`crates/ledger-tabular-protocol/src/lib.rs:13` `WorkerRequest`、`:80` `WorkerError`、`:87` `WorkerEnvelope`；全部 wire 类型均为 `Worker*`。
  - 进程 crate 名：`ledger-tabular-engine`；其 lib 首行仍写 “Query-plane worker.”（`crates/ledger-tabular-engine/src/lib.rs:1`）。
  - 客户端首行写 “One-shot client for the query worker.”（`crates/ledger-tabular-client/src/lib.rs:1`），并保留 `LEDGER_QUERY_BIN`（`:37`）。
  - 计数：`grep -rn "Worker\(Request\|Response\|Error\|Envelope\|Query\|Diff\|Preview\)" crates --include='*.rs' | wc -l` → **127**。
- **判断**：ADR-012 把「查询工作进程」定义为契约方、把「引擎」定义为可替换实现，因此 `Worker*` 有词汇依据；但 crate 已改名 `-engine`，协议文档/环境变量/错误消息仍写 worker，读者需要在两条词表之间翻译。建议统一为「engine」或「worker」一套，并在协议 crate 文档中写明角色与实现的分工。

### R18-04　72 个 Tauri IPC 命令没有单一命名约定：名词_动词与动词_名词并存

- **仓**: `src-tauri`
- **severity**: P2（wire 契约命名；无运行时影响，但 72 个命令的调用点难以按规则推导）
- **证据**（注册总表：`src-tauri/src/lib.rs:201-274`；命令总数 `grep -rn "#\[tauri::command\]" src-tauri/src/*.rs | wc -l` → **72**）：

| 约定 | 例子 | 位置 |
|---|---|---|
| 名词_动词 | `task_run_list_pending`、`task_run_start`、`task_run_cancel` | `src-tauri/src/data.rs:432` 等 |
| 动词_名词 | `create_task`、`list_tasks`、`update_task_status`、`delete_task` | `src-tauri/src/commands.rs:538` 等 |
| 脱离族前缀 | `list_task_runs_by_task` | `src-tauri/src/data.rs:1224` |
| 集合裸名词 vs 单项动词_名词 | `connections` vs `save_connection` / `delete_connection` | `src-tauri/src/connections.rs:16`、`:25` |
| 名词开头 vs 动词开头 | `model_settings` / `model_endpoint_views` vs `save_model_settings` / `test_model` | `src-tauri/src/model.rs:17`、`:42` |
| 名词_动词 vs 动词_动词_名词 | `backup_list` vs `restore_create_task` | `src-tauri/src/data.rs:1696`、`:1496` |

- **判断**：CRUD 族用动词_名词、编排族用名词_动词，本身可以是合理分层，但仓内没有任何文档声明这条规则；且 `connections`、`backup_list`、`list_task_runs_by_task` 三个例外无法被规则推导。建议在 `src-tauri/src/lib.rs` 注册表上方写一条命令命名约定，并先把三个例外改名对齐。

### R18-05　工具 wire 命名空间分裂：`db.query` 与 `data.*` 并列，`container.run` 与模块 `compute` 不同词

- **仓**: `crates/ledger-agent-tools`
- **severity**: P2
- **证据**（全部 12 个工具名，`fn name()` 返回行）：

| 工具名 | 位置 | 所在模块 |
|---|---|---|
| `container.run` | `tools/primitive/compute/container.rs:52` | `primitive/compute` |
| `model.infer` | `tools/primitive/model/model.rs:224` | `primitive/model` |
| `data.discover` | `tools/primitive/data/discover.rs:78` | `primitive/data` |
| `db.query` | `tools/primitive/data/query.rs:102` | `primitive/data` |
| `data.fetch` | `tools/primitive/data/fetch.rs:123` | `primitive/data` |
| `data.extract` | `tools/primitive/data/extract.rs:115` | `primitive/data` |
| `data.call` | `tools/primitive/data/call.rs:88` | `primitive/data` |
| `project.read` | `tools/primitive/data/file.rs:41` | `primitive/data` |
| `project.write` | `tools/primitive/data/file.rs:135` | `primitive/data` |
| `task.finalize` | `tools/business/entity/finalize.rs:74` | `business/entity` |
| `skill.create` | `tools/business/entity/skill.rs:48` | `business/entity` |
| `data.diff` | `tools/business/orchestration/diff.rs:61` | `business/orchestration` |

- `db.query` 与 `data.discover` / `data.extract` / `data.diff` 同属数据库读取族，却单独用 `db` 命名空间；模型第一次选工具时无法从命名判断 `db.query` 与 `data.extract` 的关系。
- `container.run` 的 wire 命名空间是 `container`，模块分类是 `compute`；`data.call` 是「调用 MCP 动作工具」，`call` 无信息量。
- **建议**：统一为两个层级——通道族 `data.*` / `project.*`，计算族 `compute.*` / `model.*`，系统族 `task.*` / `skill.*`；把 `db.query` 改为 `data.query` 或把数据族整体改为 `db.*`（二选一），`data.call` 改为 `data.invoke` 或 `mcp.call`。

### R18-06　公共 API 仍以已删除 crate 的名字命名错误类型（BatchError / EngineError / DataError）

- **仓**: `ledger-parquet-io`、`ledger-agent-runtime`、`ledger-workspace`、`ledger-file-reader`、`ledger-tabular-engine`
- **severity**: P2（跨 crate 公共类型名；旧 crate 已不存在，读者无法从名字回溯）
- **证据**：

| 类型 | 位置 | 旧 crate 名 | 使用计数 |
|---|---|---|---|
| `BatchError` | `crates/ledger-parquet-io/src/lib.rs:37` | `ledger-batch` → `ledger-parquet-io` | 61 |
| `BatchSummary` | `crates/ledger-parquet-io/src/lib.rs:215` | 同上 | — |
| `BatchSink` | `crates/ledger-parquet-io/src/lib.rs:229` | 同上 | — |
| `EngineError` | `crates/ledger-agent-runtime/src/error.rs:2` | `ledger-engine` → `ledger-agent-runtime` | 104 |
| `DataError` / `data_error()` | `crates/ledger-workspace/src/error.rs:24` | `ledger-data` → orchestration → 拆分 | 213 / 217 |
| `pub type Error = ledger_parquet_io::BatchError` | `crates/ledger-file-reader/src/lib.rs:20` | file-reader 的公开错误名是 BatchError | — |
| `DiffFailure` | `crates/ledger-tabular-engine/src/diff.rs` | 同层其余均为 `*Error` | — |

- **判断**：`BatchError` 与 `EngineError` 是旧 crate 名的直接残留；`ledger-file-reader` 的 `Error` 别名让「读文件失败」在类型上叫 `BatchError`，跨边界语义错误；`DataError` 是 213 处使用的最大公共错误，但「data」在本产品里几乎无所不包，无法定位到 `ledger-workspace` 数据面。
- **建议**（按收益排序）：`BatchError`→`ParquetError`、`EngineError`→`AgentRuntimeError` 或按域拆分、`DataError`→`WorkspaceError`；`DiffFailure` 统一为 `DiffError`。改名必须一次提交内完成，避免中间态。

### R18-07　数据库 schema 的哈希字段有两套命名，`extraction` 缺少 `_run` 后缀，`deliverable` 丢掉表前缀

- **仓**: `crates/ledger-db`、`crates/ledger-types`
- **severity**: P2
- **证据**：

| 概念 | extraction | diff_run | query_run |
|---|---|---|---|
| 物理 parquet 文件哈希 | `file_hash`（`schema.sql:43`） | `result_hash`（`:85`） | `result_hash`（`:107`） |
| 逻辑内容哈希 | `rows_hash`（`:44`） | `output_hash`（`:86`） | 无 |

- `output_hash` 的实际语义是逻辑内容哈希：`crates/ledger-tabular-engine/src/diff.rs:257` 用 `DiffHasher::finish()` 产出，`crates/ledger-types/src/data/types/diff.rs:88` 仅声明 `Option<String>` 无文档；而 extraction 的同义字段叫 `rows_hash`。
- 表名：`diff_run`、`query_run`、`task_run` 都带 `_run`，`extraction`（同样有 status/started_at/finished_at）不带；`crates/ledger-db/src/lib.rs:7-17` 的模块清单也因此不对称。
- `task_run_deliverable`（`schema.sql:197`）对应的 Rust 模块却叫 `deliverable`、类型叫 `DeliverableRow`（`crates/ledger-db/src/deliverable.rs:33`），丢掉了 `task_run_` 前缀，与 `diff_run`/`query_run`/`task_run` 的模块命名规则相反。
- **建议**：物理哈希统一 `file_hash` 或 `result_hash`（择一）；逻辑哈希统一 `rows_hash`（`output_hash` 改名为 `result_rows_hash` 或 `rows_hash`）；`extraction` 改 `extraction_run`；模块 `deliverable` 改 `task_run_deliverable`。

### R18-08　agent-tools 模块命名口吃、与 crate 撞名、业务分类混轴

- **仓**: `crates/ledger-agent-tools`
- **severity**: P2
- **证据**：
  - crate `ledger-agent-tools` 内再有 `pub mod tools`（`crates/ledger-agent-tools/src/lib.rs:10`）；调用点写成 `ledger_agent_tools::tools::Registry`（`crates/ledger-agent-runtime/src/agent.rs:20`），上下文重复编码。
  - `mod workspace`（`crates/ledger-agent-tools/src/lib.rs:11`）与 crate `ledger-workspace` 撞名；该模块实际内容是 `audit / capabilities / policy / session`（`crates/ledger-agent-tools/src/workspace/mod.rs:1` 自述 “Workspace-owned state that belongs to the host”），并非项目目录或 workspace crate 的存储。
  - `crates/ledger-agent-tools/src/workspace/policy.rs:1` 自述 “Compatibility shim … keep working during the migration.”；内部调用点仍走 `crate::policy::`（`crates/ledger-agent-tools/src/tools/primitive/data/mod.rs:58`），外部走 `ledger_agent_tools::policy::`（`src-tauri/src/policy.rs:14`）。
  - 业务分类混轴：`entity`（实体：`TaskFinalizeTool` + `SkillCreateTool`）、`orchestration`（活动：只剩 `DataDiffTool`）、`template`（机制：空模块，仅 `mod.rs:2` 一行注释且仍写 “restore = apply”）——`crates/ledger-agent-tools/src/tools/business/mod.rs:2-6`。
  - `entity/mod.rs:1` 自述 “Workspace-entity tools”，把系统层的 `restore_create_task` 命令写进工具 crate 文档。
- **判断**：这是本轮最密集的模块命名问题集合：口吃（tools/tools）、撞名（workspace）、混轴（entity/orchestration/template）、空分类（template）、兼容层（policy shim）。按「未上线系统禁止兼容层」规则，`policy` shim 应删除，调用方直接依赖 `ledger_workspace` / `ledger_types`。
- **建议**：`tools` 模块并入 crate 根（`pub use tools::*` 已足够）或改名 `registry`；`workspace` 模块改 `host_state` 或按职责拆 `session` / `audit` / `capabilities`；业务分类按同一轴重划（建议按「通道组合 / 持久实体 / 预填模板」或直接按 `data` / `task` / `skill` 域）。

### R18-09　宿主 `src-tauri` 模块命名：三个近义词并存，一个 catch-all 文件

- **仓**: `src-tauri`
- **severity**: P2
- **证据**：
  - `src-tauri/src/agent.rs:1`、`runtime.rs:1`、`runner.rs:1` 三文件分别承担 approval gate/event sink 实现、runtime 装配、`CommandRunner` 桥接；文件名 `agent` / `runtime` / `runner` 在自然语言里几乎同义，无法从名字判断职责边界。
  - `src-tauri/src/commands.rs` 742 行，内含 project / snapshot / analysis / task / language 五个域的命令；同目录其余文件按域命名（`connections.rs`、`conversation.rs`、`data.rs`、`model.rs`、`oauth.rs`、`policy.rs`、`project.rs`）——一个文件按机制命名、其余按域命名，违反兄弟一致性。
- **建议**：`agent.rs`→`approval_gate.rs` 或 `event_sink.rs`，`runtime.rs`→`agent_runtime.rs`，`runner.rs`→`command_runner.rs`；`commands.rs` 按域拆为 `snapshot.rs` / `analysis.rs` / `task.rs` / `project.rs` 的补充，或改名 `app.rs` 并只保留 `app_snapshot` 这类应用级命令。

### R18-10　ADR 命名治理漂移：ADR-018 未标取代、ADR-024 状态与事实相反、ADR-028 正文仍以 Apply 为术语

- **仓**: `.trae/documents/decisions`
- **severity**: P2（治理层；直接导致 R18-02 与 R18-03 无法单凭文档裁决）
- **证据**：
  - ADR-018 `:21` 的 crate 规则仍有效，但 ADR-024 `:39-40` 已按不同后缀落地，ADR-024 `:5`/`:79` 只声明取代 ADR-023，未提 ADR-018。
  - ADR-024 `:3` 写「已接受（设计定稿，未实施）」、`:81` 写「迁移顺序（未启动）」；实际 crate 名单、`ExtractionWatermark` 等改名均已落地（本轮 grep 证实 `cursors.json`/`ExtractionCursor` 零命中）。
  - ADR-030 `:18` 宣布「Apply 彻底作废」，但 ADR-028 `:164` 仍写 `ActivityKind::Apply`（代码实为 `ActivityKind::Deliver`，`crates/ledger-types/src/data/types/deliver.rs:54-62`）、`:171` 仍写「Apply 活动可写」、`:178` 仍写 `WriteBack* → Apply*`。
- **建议**：给 ADR-018 加 `superseded-by` 指针（或恢复其规则并回退 crate 名）；ADR-024 状态改「已实施」；ADR-028 正文按 ADR-030 做术语订正，或在头部逐节标注被取代范围。

### R18-11　开发命令与生成物头部仍引用已删除的 crate 名

- **仓**: `crates/ledger-agent-runtime/tests`、`crates/ledger-types`、`src/lib/generated`
- **severity**: P2（可直接导致开发者复制命令失败）
- **证据**：
  - `crates/ledger-agent-runtime/tests/docker.rs:11` 与 `tests/deps_docker.rs:11` 写 `cargo test -p ledger-engine --test docker`；实测 `cargo test -p ledger-engine --test docker --no-run` 返回 `error: package ID specification 'ledger-engine' did not match any packages`。
  - `crates/ledger-types/src/bin/export-types.rs:6` 写 `cargo run -p ledger-core --bin export-types`（crate 现名 `ledger-types`）。
  - 同一文件 `:163` 把 “Generated from crates/ledger-core” 作为生成头写入产物，已落在 `src/lib/generated/index.ts:1`（`grep -rl "crates/ledger-core" src/lib/generated schemas | wc -l` → 1）。
- **建议**：全部改为 `ledger-agent-runtime` / `ledger-types`，重跑 `npm run types:generate` 覆盖 `index.ts`；同时把测试文档里的 `-p` 包名纳入一次 grep 校验。

### R18-12　Rust 代码中仍有中文开发者注释/文档注释，违反仓库语言规则

- **仓**: `crates/ledger-types`、`crates/ledger-workspace`、`crates/ledger-connector-runtime`
- **severity**: P2（用户规则「代码仓库内禁止中文，唯一例外 `.trae/`」；非命名，但属代码内容硬规则）
- **证据**（`Grep` pattern `^\s*//.*\p{Han}`，共 8 行）：
  - `crates/ledger-types/src/bin/export-types.rs:180-181`（注释）
  - `crates/ledger-types/src/conversation.rs:119`（文档注释 `（显式 model.infer）`）
  - `crates/ledger-types/src/trace.rs:86`（文档注释示例 `读取 data/in.csv`）
  - `crates/ledger-workspace/src/deliver.rs:439`（`execution前校验`）、`:441`（`sha256前12位`）、`:621`（`ADR-023归位：从 ledger-agent-tools 下沉`）
  - `crates/ledger-connector-runtime/src/connectors/postgres/mutate.rs:29`（`sha256前12位`）
- **判断**：`agent.rs` 中的中文属 ADR-017 双语模型回复（功能数据），不在此列；上述 8 处是开发者向注释，必须英文。
- **建议**：逐行改写为英文；同时把「中文注释扫描」加入 CI（`rg` 一条命令即可）。

## §7 P3

### R18-13　注释/文档词汇漂移：apply、cursor、workspace file、in-process SQL

- **apply**（ADR-030 已彻底作废）：`crates/ledger-agent-tools/src/tools/business/template/mod.rs:2`、`crates/ledger-workspace/src/deliver.rs:770`、`:778`、`crates/ledger-workspace/src/extraction/mod.rs:592`、`crates/ledger-connector-runtime/src/connectors/snowflake/mod.rs:10`、`crates/ledger-connector-runtime/src/server/tests/protocol.rs:76`。
- **cursor**（ADR-024 已改 watermark）：`crates/ledger-db/src/schema.sql:21`（“current cursor”）、`crates/ledger-connector-runtime/src/connector.rs:253`、`:365`、`crates/ledger-connector-runtime/src/connectors/postgres/extract.rs:142`、`crates/ledger-connector-runtime/src/connectors/snowflake/extract.rs:154`。HTTP 分页 cursor 是外部概念，保留。
- **workspace file**（ADR-025 已改 project file）：`crates/ledger-types/src/trace.rs:30`、`:54`、`:56`、`:60`、`crates/ledger-types/src/types.rs:155`、`crates/ledger-types/src/data/types/extraction.rs:6`、`crates/ledger-agent-runtime/src/execute.rs:220`、`crates/ledger-settings/src/lib.rs:1`。LLM prompt 里的 “workspace” 属 ADR-025 明示保留项，不属于本条。
- **in-process SQL**：`crates/ledger-types/src/data/types/dag.rs:273-276` 与 `:299-309` 仍写 DuckDB 在宿主进程内 FFI 执行；ADR-033 已把 agent 生成的 transform 全部下沉容器。这是**文档与现行架构相反**，不只是命名。
- **旧 crate 名**：`crates/ledger-agent-tools/src/lib.rs:2` 写 “conversation loop lives in `ledger-agent`”（现为 `ledger-agent-runtime`）；`crates/ledger-workspace/src/scalar.rs:1` 写 “owned by `ledger-core`”；`crates/ledger-workspace/src/error.rs` 文档写 “`ledger-agent-tools` maps this error into its own `DataError`”（实为 `ToolError`）。

### R18-14　一词双义：deliverable、restore、profile、failure/error

- **deliverable**：`task_run.phase = 'deliverable'`（`crates/ledger-db/src/schema.sql:141`）与 `task_run_deliverable` 单 sink 行（`:197`）同词；`DeliverableRow`（`crates/ledger-db/src/deliverable.rs:33`）既不是 task 阶段也不是完整记录。建议 sink 行改 `task_run_sink`，`deliverable` 只保留任务阶段含义（**决策点**）。
- **restore**：`restore_snapshot`（`src-tauri/src/commands.rs:392`）是 workspace 快照回滚，`restore_create_task`（`src-tauri/src/data.rs:1496`）是客户库数据还原预填；两个「restore」对象不同。建议前者改 `rollback_snapshot` 或 `restore_workspace_snapshot`。
- **profile**：`ColumnProfile` / `TableProfile`（`crates/ledger-agent-context/src/profile.rs`）是列统计；`destination_key(profile: &str, …)`（`crates/ledger-settings/src/credentials.rs`）是凭证档案。建议后者改 `credential_profile`。
- **failure/error**：`crates/ledger-workspace/src/error.rs`（`DataError`）与 `failure.rs`（`AttemptFailure`）并存；两者语义不同但词根相同，建议 `failure.rs` 改名 `attempt_failure.rs` 或把类型移入 `error.rs`。

### R18-15　模块路径口吃：`ledger_types::types::`、`ledger_types::data::types::`

- `crates/ledger-types/src/lib.rs:8` 有 `pub mod types`、`:16` 又 `pub use types::*`；`crates/ledger-types/src/data/mod.rs:3` 再有 `pub mod types`、`:6` 再 `pub use types::*`。结果同一类型有两种路径：`ledger_types::RunRecord` 与 `ledger_types::types::RunRecord`；内部还有 `ledger_types::data::types::…`。
- 建议删除中间的 `types` 模块层，或只保留一个公开路径，避免 `types` 在 crate 名、模块名、目录名连续出现三次。

## §8 误报剔除

| 原候选 | 被推翻理由 |
|---|---|
| `crates/ledger-connector-runtime/src/connectors/http.rs:204` 的 `fn apply` 是 ADR-030 的 Apply 残留 | 否。该方法是 HTTP 凭证/固定头的英文动词 “applies authentication headers”，与领域命令名无关。 |
| `Worker*` 类型是「同一值两种拼法」的 P1 | 反驳轮指出：`Worker*` 命名的是 ADR-012 定义的协议角色（契约方），`-engine` 命名的是可替换实现，不在同一命名轴；且协议 crate 无 `PROTOCOL_VERSION`、无外部消费方，「冻结契约」抗辩不成立。因此降为 P2，并收窄为「文档/环境变量/错误消息词汇漂移」。 |
| `restore_create_task` 违反 ADR-030「系统层不新增 restore 命令」 | 否。其文档明确写「prefill shortcut … does not create a new execution path」（`src-tauri/src/data.rs:1482-1487`），且 ADR-028 允许业务层快速派生 restore task。保留为 P3 的 `restore` 一词双义。 |
| ADR-024 写「未实施」= 代码未落地 | 否。代码已落地；缺陷在 ADR 状态字段，归入 R18-10 的文档治理，不另立代码 finding。 |
| `DataSetRef` 计数 185 | 口径不同（含 `schemas/`、`dist/` 等）。本报告采用 `crates + src-tauri + src/lib` 的 162，命令见 R18-01。 |
| DB row 结构体未加 `rename_all = "camelCase"` 是 wire 契约漏洞 | 否。`ledger-db` 的 `*Row` 是内部持久化结构，不直接跨 IPC；对外 DTO 在 `src-tauri` 侧转换。 |
| 生产代码直接依赖 sqlx / tabular-engine（round17 R17-01/02） | 已在工作树修复：两者位于 `crates/ledger-workspace/Cargo.toml:44` 起的 `[dev-dependencies]`（`:48`、`:49`）。 |

## §9 已核验通过的不变量

1. **ADR-025 值维度改名已落地**：`grep -rn "workspace:" crates src-tauri --include='*.rs'` 仅剩测试辅助参数（`crates/ledger-agent-runtime/tests/deps_docker.rs:99`）与 `/workspace` 挂载点（`crates/ledger-agent-runtime/src/selfcheck.rs:220`）；`ProjectFile`、`ProjectDirSummary`、`open_project`、`list_project_files` 均在位。
2. **工具 wire 名全部为 `namespace.verb` 形式**：12/12 命中点均为点分两段；无 `workspace.read` / `workspace.write` 残留（ADR-025 已全部改 `project.*`）。
3. **错误码单一枚举**：`ErrorCode` 为全仓唯一词汇，`#[serde(rename_all = "SCREAMING_SNAKE_CASE")]`（`crates/ledger-error-codes/src/lib.rs:19`），28 个变体；未发现第二套字符串码表。
4. **wire 结构体 camelCase 一致**：`ledger-types` / `connector-protocol` / `tabular-protocol` / `ledger-db` 的对外结构体均带 `rename_all = "camelCase"`；仅内部 DB row 未加，不属 wire。
5. **无 crate 循环依赖**：沿用 round17 的拓扑结论，本轮新增的 `run_gate` / `snapshot_lifecycle` 仍位于 `ledger-agent-runtime` 内，未新增 crate、未改变依赖方向（`cargo metadata` 包数仍 19）。
6. **前端无中文标识符**：`src/` 的 TS/TSX 声明标识符无中文；中文仅出现在 UI 文案字符串（允许）。
7. **项目正式名唯一**：全仓未发现 `Ultra Station` / `Liger Workspace` 等旧别名。
8. **R17-01/R17-02 修复有效**：`ledger-tabular-engine` 与 `sqlx` 已从生产依赖移到 `[dev-dependencies]`（`crates/ledger-workspace/Cargo.toml:44-49`），release 链接泄漏关闭。

## §10 覆盖率清单

**审了**：
- 19 个 package 的 `Cargo.toml`、`cargo metadata` 包名/target 清单
- 18 个 crate 的 `lib.rs` 导出模块与首行文档、全部 `pub struct/enum/trait/fn` 名称（约 500 条）
- 7 个 `src-tauri` 域模块的首行文档与模块职责
- 72 个 Tauri 命令名（注册总表 `src-tauri/src/lib.rs:201-274`）
- 12 个 agent 工具 wire 名
- 11 张 SQLite 表的表名/列名（`crates/ledger-db/src/schema.sql`）
- 116 个 `src/lib/generated/*.ts` 与 113 个 `schemas/*.json`（命名与头部抽样 + 全量 grep 旧词）
- 6 份命名相关 ADR（018/023/024/025/028/030）
- Rust 注释中的旧词汇、中文、旧 crate 名（全量 grep）

**没审**：
- 第三方 crate 内部结构
- 前端视觉/交互与 `ledger-website` 仓
- 测试用例的业务断言正确性（只看命名与文档）
- 运行时行为、构建产物、Docker 镜像内容
- `dist/` 构建输出与 `target/`

## §11 修复优先级与决策点

| 序号 | Finding | 动作 | 前置 |
|---|---|---|---|
| 1 | R18-02 | 决策：crate 角色后缀统一到 `-worker/-host` 或 `-runtime/-engine`；补 ADR supersede | **需用户拍板** |
| 2 | R18-01 | `DataSet*`→`Dataset*` 全量纯重命名 + 重生成类型 | 无 |
| 3 | R18-06 | 错误类型改名（`BatchError`→`ParquetError`、`EngineError`→`AgentRuntimeError`、`DataError`→`WorkspaceError`） | 与 R18-02 同批 |
| 4 | R18-03 | 决策：tabular 平面统一 `engine` 或 `worker`；同步协议文档/环境变量/错误消息 | **需用户拍板** |
| 5 | R18-04/05 | 写一条 IPC/工具命名约定，修 3 个例外与 `db.query`/`container.run` | 无 |
| 6 | R18-07 | schema 哈希字段与 `extraction_run` / `task_run_deliverable` 模块改名 | 未上线，可直接改 schema |
| 7 | R18-08/09 | agent-tools 分类重划、删除 policy shim、宿主模块改名 | 无 |
| 8 | R18-10/11 | ADR 状态订正、测试命令与生成头修正并重跑生成 | 无 |
| 9 | R18-12 | 8 处中文注释改英文 + CI 扫描 | 无 |
| 10 | R18-13/14/15 | 注释词汇、一词双义、模块口吃；随相关重构顺带处理 | 无 |

**决策点（不代决）**：
- **D-1**：进程 crate 角色后缀——回归 ADR-018（`-host`/`-worker`），还是追认 ADR-024（`-runtime`/`-engine`）？影响 2 个 bin crate + `ledger-agent-runtime`。
- **D-2**：tabular 平面角色词——统一 `engine`（贴合 crate 名）还是 `worker`（贴合 ADR-012 契约角色）？影响 127 处 `Worker*` 与协议文档。
- **D-3**：`deliverable` 是否保留双义（任务阶段 vs 单 sink 行）？若拆分，sink 行改 `task_run_sink`，影响表名、Rust 类型与前端。

## §12 台账指针

本仓没有 `.trae/documents/findings.md`，本轮 finding 以本报告为唯一载体（时点快照，不事后改写）。下一轮应优先复核 R18-01、R18-02、R18-06 的落地状态，并对 R18-04/05 的命名约定是否写入代码/文档做存在性确认。

---

## 附录：证据命令快照

```text
$ ~/.cargo/bin/cargo metadata --no-deps --format-version 1   # 19 packages
$ grep -rn "DataSetRef" crates src-tauri src/lib --include='*.rs' --include='*.ts' | wc -l
162
$ grep -rn "\bDataset\b" crates --include='*.rs' | wc -l
29
$ grep -rn "Worker\(Request\|Response\|Error\|Envelope\|Query\|Diff\|Preview\)" crates --include='*.rs' | wc -l
127
$ grep -rn "#\[tauri::command\]" src-tauri/src/*.rs | wc -l
72
$ grep -rn "BatchError" crates --include='*.rs' | wc -l
61
$ grep -rn "EngineError" crates src-tauri --include='*.rs' | wc -l
104
$ grep -rn "\bDataError\b" crates src-tauri --include='*.rs' | wc -l
213
$ grep -rn "\bdata_error(" crates src-tauri --include='*.rs' | wc -l
217
$ grep -rl "crates/ledger-core" src/lib/generated schemas | wc -l
1
$ ~/.cargo/bin/cargo test -p ledger-engine --test docker --no-run
error: package ID specification `ledger-engine` did not match any packages
$ grep -rn "^\s*//.*\p{Han}" crates --include='*.rs'   # 8 lines
```

## 补记（2026-12-02，用户校正）

本节不改写上方 findings，只记录一次事实性校正及其对结论的覆盖关系。

### 校正：进程 crate 命名不是未决冲突

2026-11-28 的命名讨论经过多轮反复，最终定论在 08:00:37：

> 准确性优先于同轴一致。`tabular-service` → `ledger-tabular-engine`，`agent-service` → `ledger-agent-runtime`；不为了形式上的同轴统一牺牲语义准确。

同日 07:39 的 `service` 统一方案在 08:00 被明确推翻；ADR-024（commit `54280b3`，14:52）按 `connector-runtime` / `tabular-engine` / `agent-runtime` 落地，与当前代码一致。三种后缀是「engine = 计算执行器、runtime = 协调/运行时」的故意语义区分，不是违约。

### 结论变更

| 原结论 | 校正后 |
|---|---|
| R18-02 P1：crate 角色后缀契约冲突 | **撤回为代码 finding**。真实缺陷只有 ADR-018 未标 supersede，已由 `c4786b2` 修复 |
| D-1：`-host/-worker` vs `-runtime/-engine` | **关闭**。维持 `connector-runtime` / `tabular-engine` / `agent-runtime`，不改名 |
| R18-03 P2：tabular 角色词分裂 | **降为 P3 措辞问题**。`Worker*` 是 ADR-012 协议角色名，`-engine` 是 crate 实现名，两者不在同一命名轴；不再提议改 127 处类型 |
| D-2：tabular 统一 `engine` 或 `worker` | **关闭**。保留现状，只按需修文档里的 “query worker” 措辞 |
| §11 修复优先级第 1、4 项 | 删除；批 1 从 D-5 + R18-06 开始 |

### 证据

- 会话记忆 `20261128/session_memory_6b09d4e76f0ec477dab6f76c.jsonl` L106（2026-11-28 08:00:37）与 L92–L95（07:33–07:40 的 service 中间方案）。
- ADR-024 commit `54280b3`（2026-11-28 14:52）及当前 `cargo metadata` 包名。
- 批 0 提交 `c4786b2` 已补 ADR-018 → ADR-024 的 supersede 指针。

置信度：定论（有会话记忆与 git 提交双向取证）。
