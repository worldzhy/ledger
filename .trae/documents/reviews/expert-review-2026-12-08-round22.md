# Expert Review — Round 22：项目架构与模块框架正确性、标准性

- 日期：2026-12-08
- Scope：`workspace`
- 主仓：`/Users/worldzhy/src/ledger`
- 评审方式：只读；不修改实现、不建迁移、不改 backlog
- 评审标准：框架正确性、框架标准性；安全与数据正确性仅在其破坏架构边界或核心契约时纳入

## 1. 锚点

| 字段 | 值 |
|---|---|
| Repo | `/Users/worldzhy/src/ledger` |
| Branch | `dev`（非 main） |
| HEAD | `14ab8fe` |
| 开始时间 | 2026-12-08 14:40:01 CST |
| 结束时间 | 2026-12-08 15:20:30 CST |
| 工作树 | 取证开始与结束时均为 clean；`git status --short` 无输出，dirty 文件数为 0 |
| 交付改动 | 仅新增本报告；交付前 `git status --short` 仅显示 `?? .trae/documents/reviews/expert-review-2026-12-08-round22.md` |
| 并行会话 / provisional | 无被审域在途改动；结论非 provisional |
| 执行证据环境断言 | 探针重跑前输出 `14ab8fe`，随后 `git status --short` 无输出 |

锚点命令：

```bash
git rev-parse --abbrev-ref HEAD
git rev-parse --short HEAD
git status --short
date '+%Y-%m-%d %H:%M:%S %Z'
```

## 2. 范围与方法

### 2.1 范围解析

纳入：

- Tauri 主进程与 IPC：`src-tauri/`、`src/lib/`。
- React 前端：`src/`。
- Rust workspace：`Cargo.toml` 声明的 `src-tauri` 与 `crates/*`。
- 进程边界：connector runtime、tabular engine、agent container runner。
- 数据面：SQLite 元数据、内容寻址 Parquet、extraction/diff/transform/deliver/restore。
- 契约与治理：ADR、生成类型、CI、README 架构说明。

明确排除：

- 另一工作目录 `/Users/worldzhy/src/ledger-website`（历史环境名 inceptionpad）；本轮目标是 ledger 主仓。
- `node_modules/`、`target/` 及第三方依赖源码。
- 真实云数据库、真实 Docker 网络和发布安装包的端到端行为；相关结论只覆盖源码与实际执行的本地探针。

### 2.2 机械取证

以下清单由同一 Python 命令复算，未手数：

```bash
python3 - <<'PY'
from pathlib import Path
root=Path('.')
manifests=list((root/'crates').glob('*/Cargo.toml'))+[root/'src-tauri/Cargo.toml']
rust_all=[p for base in (root/'crates',root/'src-tauri') for p in base.rglob('*.rs') if 'target' not in p.parts]
rust_src=[p for p in rust_all if 'src' in p.parts]
rust_tests=[p for p in rust_all if p.parent.name=='tests' or p.stem in {'test','tests'}]
ts=[p for p in (root/'src').rglob('*') if p.suffix in {'.ts','.tsx'}]
ts_tests=[p for p in ts if '.test.' in p.name or '.spec.' in p.name]
workflows=list((root/'.github/workflows').glob('*.yml'))+list((root/'.github/workflows').glob('*.yaml'))
print('CRATE_MANIFESTS=',len(manifests))
print('RUST_SRC_FILES=',len(rust_src))
print('RUST_TEST_NAMING_FILES=',len(rust_tests))
print('TS_SOURCE_FILES=',len(ts))
print('TS_TEST_FILES=',len(ts_tests))
print('CI_WORKFLOWS=',len(workflows))
PY
```

输出口径：

| 项目 | 命令输出 |
|---|---:|
| workspace crate manifests（含 `src-tauri`） | 19 |
| `src` 下 Rust 源文件 | 252 |
| Rust 测试命名文件（`tests` 目录或 `test/tests` 文件名口径） | 42 |
| TypeScript / TSX 源文件 | 202 |
| 前端 test/spec 文件 | 9 |
| CI workflow | 1 |

版本矩阵：Rust workspace `0.1.0`、edition 2021（`Cargo.toml:25-27`）；npm package `0.1.0`（`package.json:2-5`）；CI Node 22（`.github/workflows/verify.yml:16-19`）。仓内 crate 均为 workspace path 依赖，无跨仓版本 pin。

### 2.3 并行与反驳

按风险域分为四路：crate/ADR 架构、数据与交付、运行时与进程边界、前端/IPC/门禁。另以两路无共享推理上下文的独立代理尝试推翻候选 P1；它们只接收结论与 `file:line`。由于使用同一基础模型，这只构成**部分独立**复核，最终由主会话读码与探针裁决。无失败或重跑的评审分路。

### 2.4 门禁与探针

| 命令 | 结果 | 置信级别 |
|---|---|---|
| `npm run verify` | 通过；Vitest 输出 9 个文件、27 个测试全绿，`types:check` 通过 | executed |
| `cargo fmt --all -- --check` | 通过 | executed |
| `cargo clippy --workspace --all-targets -- -D warnings` | 通过 | executed |
| `cargo test --workspace` | 通过 | executed |
| `cargo tree -p ledger --prefix none` 后检查依赖名 | `SQLX_IN_MAIN=True`、`DUCKDB_IN_MAIN=False`、`AWS_SDK_IN_MAIN=False` | executed |
| `/tmp/ledger-expert-review-22` 运行时探针 | 关键输出见各 P1；退出码 0 | executed |

探针重跑命令：

```bash
git rev-parse --short HEAD
git status --short
CARGO_TARGET_DIR=/Users/worldzhy/src/ledger/target \
  ~/.cargo/bin/cargo run --quiet --manifest-path /tmp/ledger-expert-review-22/Cargo.toml
```

探针位于仓外，不修改被测源码；它直接链接当前工作树 crate。其警告仅为探针自身两个 unused imports，不影响结果。全绿门禁不代表下述路径已有回归测试；探针正是对现有测试盲区的补充。

## 3. 结论摘要与维度评分

**总体判断：架构方向基本正确，但关键路径尚未达到“框架正确性”标准。** crate 依赖无环，重计算引擎与主进程的隔离大体清晰，Tauri IPC 有单一生成入口，TransformRunner 的依赖注入方向正确；但实际 DAG Transform 存在确定性自死锁，项目路径与数据库隔离可被同名目录或 `..` 破坏，内容寻址删除与交付审批没有维持应有不变量，ADR-024 与当前 SQLx 主进程依赖也未完成显式决策迁移。

- P0：无。
- P1：`R22-01` 至 `R22-08`。
- P2：`R22-09` 至 `R22-16`。
- 上一轮：`R21-01`、`R21-03`、`R21-04`、`R21-05` 已验证修复；`R21-02` 的白名单根因仍存在，由 `R22-08` 承接。

| 维度 | 评分 | 结论 |
|---|---:|---|
| 安全 / 隔离 | 6/10 | 进程沙箱方向正确，但项目文件边界与项目 DB 隔离不成立 |
| 架构 | 6/10 | crate 图清晰；工作区锁的所有权跨层重复，主进程重依赖决策漂移 |
| 契约 | 5/10 | IPC 契约强；备份、第二门、ADR-040 reviewable columns 契约未闭合 |
| 测试 | 7/10 | 当前套件全绿，但关键不变量缺少回归覆盖 |
| 门禁 | 7/10 | fmt/clippy/test/types 完整；CI 缺 Vite build 与作业级资源控制 |
| 治理 | 6/10 | ADR 体系完整，但 ADR-024/029 取代关系和 README 布局未同步 |

## 4. P0

无。当前范围是本地单用户应用，没有发现任意登录用户可达的越权、密钥泄露、数据丢失或生产破坏路径。本地项目操作者可达的隔离与正确性问题按 P1 记录，没有夸大为远程 P0。

## 5. P1

### R22-01：实际 DAG Transform 路径对同一 Tokio Mutex 重入，形成确定性自死锁

| 字段 | 值 |
|---|---|
| Severity | P1 |
| Confidence | executed（锁行为探针）+ static（实际调用链） |
| 可达性 | 任意本地用户执行含 Transform 的 DAG preview/start/next |
| 影响 | 可用性；Transform 节点无法完成 |
| 暴露面 | live |
| 可利用性 | 直接、确定发生，不依赖时序竞态 |

证据：

- `AppState.project_dir_lock` 是 `tokio::sync::Mutex`：`src-tauri/src/lib.rs:25-37`。
- `task_run_preview` 持锁后调用 `preview_graph`：`src-tauri/src/workbench/task_run/approval.rs:29-34,63-78`。
- `task_run_start`、`task_run_next` 同样在持锁期间等待 executor：`src-tauri/src/workbench/task_run/execute.rs:29-36,59-80,124-129,161-182`。
- `TransformContainerRunner::run` 再获取同一个锁：`src-tauri/src/transform_runner_impl.rs:58-65`。
- 探针输出：`C1_SAME_ASYNC_MUTEX_RELOCK_TIMED_OUT=true`。

复现路径：运行含 Transform 的 finalized DAG；外层 command guard 尚未释放，runner 在同一 async task 中等待同一 mutex。Tokio Mutex 不可重入，因此不是偶发性能问题。

修复方向：工作区互斥只能有一个明确 owner。优先把锁放在 DAG command/executor 的单一边界，runner 接收已序列化执行的上下文，不再反向锁 AppState；补一条经过实际 TransformRunner 的死锁回归测试，而非仅测试 mutex 类型。

### R22-02：两份 `resolve_within` 都允许 `..` 弹出项目根目录

| 字段 | 值 |
|---|---|
| Severity | P1 |
| Confidence | executed |
| 可达性 | 本地项目操作者；`model.infer` 路径还经过其既有的逐次确认 |
| 影响 | 项目目录隔离破坏、目录外文件读取 |
| 暴露面 | live |
| 可利用性 | 直接；不需要 symlink |

证据：

- Parquet ProjectFile resolver 对 `ParentDir` 仅 `pop()`：`crates/ledger-parquet-catalog/src/resolve.rs:26-38`；调用点为 `crates/ledger-parquet-catalog/src/resolve.rs:88-109`。
- Agent context resolver 有相同实现：`crates/ledger-agent-context/src/lib.rs:50-75`；显式文件读取在 `crates/ledger-agent-context/src/lib.rs:433-454`。
- 探针输出：
  - `C2_PROJECT_FILE_ESCAPE=Ok(".../outside.txt")`
  - `C7_MODEL_EXPLICIT_FILE_ESCAPE=Ok(("outside-secret", 14))`

ProjectFile 分支虽要求匹配 SHA-256，但这只是内容校验，不是路径 containment；agent-context 分支无此哈希前提。两份实现的注释都声称拒绝 parent traversal，实际不变量相反。

修复方向：统一为一个经过测试的路径原语；遇到根深度为 0 的 `ParentDir` 必须拒绝，或在 canonicalize 后验证 `strip_prefix(canonical_root)`。两个消费域都应增加 `../outside` 与多段 `a/../../outside` 阴性测试。

### R22-03：备份 dry-run 可返回未持久化的 backup id，且 sidecar 的备份位置依赖进程 cwd

| 字段 | 值 |
|---|---|
| Severity | P1 |
| Confidence | executed（假成功）+ static（cwd 路径链） |
| 可达性 | 本地用户执行要求 before-image backup 的 Deliver dry-run |
| 影响 | 正确性、可恢复性；UI 得到不存在的恢复点 |
| 暴露面 | live |
| 可利用性 | 直接；FK 失败即可触发 |

证据：

- `persist_backup` 捕获所有 DB 错误后仍返回 `Ok(backup_id)`：`crates/ledger-workspace/src/deliver.rs:90-146`。
- 探针触发 SQLite FK code 787 后输出：`C3_DRY_RUN_RETURNED_UNPERSISTED_BACKUP=true`。
- PostgreSQL snapshot 写入相对路径 `.ledger/parquet`：`crates/ledger-connector-runtime/src/connectors/postgres/mutate/listed.rs:81-89`。
- MCP snapshot 同样使用相对路径：`crates/ledger-connector-runtime/src/connectors/mcp/mutate.rs:416-461`。
- sidecar spawn 没有 `current_dir`：`crates/ledger-connector-client/src/lib.rs:215-227`。
- restore 以 backup row 为入口并依赖其引用：`src-tauri/src/workbench/restore.rs:40-62`。

“unit-test stubs”不能成为生产路径吞掉所有持久化错误的理由。相对 cwd 也不能保证 blob 与当前 `project_dir` 的全局 store 一致。

修复方向：由控制平面把明确的绝对 blob 目录传给 connector；只有 backup row 与 blob 都持久化成功后才返回 id。删除该 fail-open 分支，并用“FK 失败必须使 dry-run 失败”和“返回 id 必须可 restore 解析”两类测试闭合。

### R22-04：项目数据库仅按目录 basename 命名，不同项目共享同一 SQLite

| 字段 | 值 |
|---|---|
| Severity | P1 |
| Confidence | executed |
| 可达性 | 本地用户打开位于不同父目录、但末级目录同名的两个项目 |
| 影响 | 跨项目元数据混用、正确性与隔离破坏 |
| 暴露面 | live |
| 可利用性 | 直接 |

证据：`crates/ledger-db/src/lib.rs:74-90` 只取 `project_dir.file_name()`，再拼接 `~/.ledger/projects/<name>`；打开逻辑见 `crates/ledger-db/src/lib.rs:101-132`。

探针对 `a/same-name` 与 `b/same-name` 分别打开数据库，在第一个连接写入后从第二个连接读到同一行：

```text
C4_SAME_BASENAME_SHARES_DB=true
```

修复方向：项目存储 key 应来自 canonical project path 的稳定哈希，显示名与存储身份分离；打开项目时校验记录中的 canonical path，避免哈希配置错误时静默串库。

### R22-05：`delete_diff` 无条件删除可被其他 diff 共享的内容寻址 blob

| 字段 | 值 |
|---|---|
| Severity | P1 |
| Confidence | executed |
| 可达性 | 本地用户删除一个结果内容与其他 diff 相同的 diff |
| 影响 | 其他记录的产物可用性、血缘正确性 |
| 暴露面 | live |
| 可利用性 | 直接 |

证据：`crates/ledger-parquet-catalog/src/listing.rs:147-176` 在读取 `result_hash` 后直接 `fs::remove_file`，没有引用计数。相邻的 extraction 删除反而实现了 hash 引用检查：`crates/ledger-parquet-catalog/src/listing.rs:119-133`，说明同一 store 的不变量在两处实现不一致。

探针让两个 diff 指向同一 hash，删除第一个后解析第二个：

```text
C5_REMAINING_DIFF_AFTER_SHARED_BLOB_DELETE=Err(NotFound)
```

修复方向：集中实现全 store 的引用计数/GC，不在 diff 局部直接删文件；DB row 删除与 blob 回收应按“先解除引用、确认全表无引用、再回收”执行，并加入共享 hash 回归测试。

### R22-06：交付第二门未绑定备份身份与已复核内容，审批后内容可变化而门仍通过

| 字段 | 值 |
|---|---|
| Severity | P1 |
| Confidence | executed（第二门谓词）+ static（审批与执行链） |
| 可达性 | 本地用户在 preview/approve 与 execute 之间改变 review，或 backup 引用发生变化 |
| 影响 | 审批完整性、交付正确性、可恢复性 |
| 暴露面 | live |
| 可利用性 | 需正常操作链条，不需要并发竞态 |

证据：

- 审批只持久化 IPC 传入的 plan 与 RowImpact：`src-tauri/src/workbench/task_run/approval.rs:89-129`。
- 第二门只比较 insert/update/delete：`crates/ledger-workspace/src/deliver.rs:167-179`。
- Load 在执行时重新生成当前 reviewed subset：`crates/ledger-workspace/src/executor/runtime.rs:91-105`，subset 从当前 reviews log 计算：`crates/ledger-workspace/src/transform/review.rs:280-360`。
- 探针对仅 backup id 与 taken_at 不同的两个 RowImpact 得到：`C6_SECOND_GATE_IGNORES_BACKUP_AND_TIMESTAMP=true`。

`taken_at` 不同本身不应阻断重跑；问题是 backup 身份与已复核内容 hash 没有成为审批依据。行数相同不能证明交付内容相同。

修复方向：preview 时冻结输入结果 hash、review log/override hash、备份 id 与计划；approve 应从服务端测量结果派生，而非信任 IPC 回传。execute 必须消费该冻结快照，任何内容变化都使审批失效。

### R22-07：主进程实际链接 SQLx，违反 ADR-024 的显式核心约束，ADR-029 未完成取代

| 字段 | 值 |
|---|---|
| Severity | P1 |
| Confidence | executed |
| 可达性 | 架构级，每次主进程装配 |
| 影响 | 已接受架构契约与真实依赖图不一致 |
| 暴露面 | live binary + governance |
| 可利用性 | 直接可测，不涉及攻击 |

证据：

- ADR-024 明确写道“主进程不链接 sqlx / aws-sdk / duckdb”：`.trae/documents/decisions/024-crate-reorganization.md:18-20`。
- 主进程直接依赖 `ledger-db`：`src-tauri/Cargo.toml:29-34`。
- `ledger-db` 在主进程打开 SQLx SQLite pool：`crates/ledger-db/src/lib.rs:101-132`。
- 依赖树检查输出：`SQLX_IN_MAIN=True`，同时 `DUCKDB_IN_MAIN=False`、`AWS_SDK_IN_MAIN=False`。
- ADR-029 引入 SQLite 元数据存储，但其状态、相关和正文没有 `Supersedes`/取代 ADR-024：`.trae/documents/decisions/029-sqlite-metadata-store.md:1-8,30-50`。Grep 亦确认该文件没有 ADR-024 取代声明。

反驳轮指出“后出的 ADR-029 可能默示改变边界”。裁决：架构演进可以合法，但必须显式修改旧约束；当前文档仍把“不链接 SQLx”称为核心约束，因此实现与治理两者至少一方错误。

修复方向：二选一并写清决策：恢复 sidecar/独立进程边界；或以新 ADR 显式取代 ADR-024 的 SQLx 禁令，说明为何 SQLite SQLx 是可接受例外，并更新依赖门禁。不能只改 README 或依赖注释。

### R22-08：ADR-040 reviewable columns 白名单未实现，未知列也会被标记 resolved 并进入交付

| 字段 | 值 |
|---|---|
| Severity | P1 |
| Confidence | executed |
| 可达性 | 本地 reviewer 对任意 reviewable transform 执行 Resolve |
| 影响 | 正确性；系统宣称已解决，实际交付原值 |
| 暴露面 | live |
| 可利用性 | 直接；IPC 可提交不存在列，UI 也无声明元数据可用 |

证据：

- ADR-040 要求 registration metadata 中的 whitelist：`.trae/documents/decisions/040-review-two-phase-model.md:145-154`。
- `RegisterTransform`、`TransformNodeConfig`、`TransformRecord` 均无该字段：`crates/ledger-workspace/src/transform/register.rs:397-416`、`crates/ledger-types/src/data/types/dag.rs:360-376`、`crates/ledger-types/src/data/types/transform.rs:303-356`；对 crates 的 `reviewable_columns|reviewableColumns` Grep 无匹配。
- apply 校验状态与 evidence，但不校验 Resolve 目标列：`crates/ledger-workspace/src/transform/review.rs:117-147`。
- 交付时找不到列便静默保留原单元格：`crates/ledger-workspace/src/transform/review.rs:336-350`。
- 前端仅排除系统保留列，把其余全部当作可解决列：`src/features/dataset/review-panel.tsx:88-93,424-455`。
- 探针输出：

```text
C13_NONEXISTENT_COLUMN_RESOLVED_COUNT=1
C13_DELIVERED_ROW_AFTER_MISSING_TARGET=[[Some(String("original-source")), Some(String("original-value"))]]
```

这承接 `R21-02`：从首列启发式改成调用者给列名，只改变错误形态，没有实现声明与白名单。

修复方向：在 transform registration/domain metadata 中加入 reviewable columns，生成同一 IPC 类型；后端同时验证“列存在且在白名单”，前端只渲染该集合。未知列必须使 Resolve 失败，不能产生 resolved 状态。

## 6. P2

| ID | 主题 | 证据与判定 | 修复方向 |
|---|---|---|---|
| R22-09 | 持久化枚举 fail-open | `TransformStatus::from_stored` 把未知值当 Succeeded：`crates/ledger-types/src/data/types/transform.rs:87-93`；探针输出 `C11_UNKNOWN_TRANSFORM_STATUS=Succeeded`。extraction 对未知 write_mode/status 也默认 Replace/Committed：`crates/ledger-workspace/src/extraction/mod.rs:631-648`。 | 对未知持久化值返回 decode error，避免损坏数据被提升为成功状态。 |
| R22-10 | task-run 状态机停留在 Tauri 聚合与 String | 聚合规则位于 `src-tauri/src/workbench/task_run/status.rs:70-159`；DB/domain row 直接暴露 `phase/status: String`：`crates/ledger-db/src/task_run.rs:42-70`。字符串存储本身不是独立 ADR 违约，问题是领域层缺少可穷尽类型与统一转移函数。 | 把状态词汇和转移下沉到轻量 domain crate，Tauri 只做适配；DB 边界解码失败应显式报错。 |
| R22-11 | tabular wire 无版本握手 | `WorkerRequest`/`WorkerEnvelope` 无版本字段：`crates/ledger-tabular-protocol/src/lib.rs:11-17,85-90`；connector 有 `PROTOCOL_VERSION`：`crates/ledger-connector-protocol/src/protocol.rs:18-57`。 | 若 sidecar 可能跨版本复用，增加启动握手；若坚持同构建绑定，也应把该约束写进协议和启动校验。 |
| R22-12 | Deliver 复用 Query 的 30 秒预算，TIMEOUT 又标 retryable | 常量：`crates/ledger-connector-client/src/lib.rs:188-195`；Deliver 使用 QUERY_TIMEOUT：`crates/ledger-connector-client/src/lib.rs:486-496`；Timeout retryable：`crates/ledger-error-codes/src/lib.rs:128-137`。未找到自动重试实现，因此不认定“自动重复写”。 | 为 Deliver 定义独立预算与取消语义；只有具备幂等键时才允许自动重试。 |
| R22-13 | MCP discover/query 使用不同能力判定轴 | discover/extract 依赖名称+描述推断 Data/Action：`crates/ledger-connector-runtime/src/connectors/mcp/tools.rs:28-52`、`crates/ledger-connector-runtime/src/connectors/mcp/mod.rs:85-102,120-137`；query 则按 input schema 与 readOnlyHint 选择：`crates/ledger-connector-runtime/src/connectors/mcp/mod.rs:176-200`、`crates/ledger-connector-runtime/src/connectors/mcp/tools.rs:98-137`。 | 统一为显式 capability descriptor，避免同一工具在 discover 与 query 中角色漂移。query 已有只读 SQL 校验，不将此问题描述成任意写。 |
| R22-14 | execute resume 成功后不清除历史 failed_nodes | 失败时 push：`crates/ledger-workspace/src/executor/mod.rs:126-134`；成功路径只 push completed：`crates/ledger-workspace/src/executor/mod.rs:136-149`。仅 preview 有 clear，execute 没有对应清理。 | 节点成功后移除其失败标记，并测试 failed→resume→completed 的最终投影。 |
| R22-15 | README crate 布局已过期 | `README.md:50-68` 仍列 ledger-core/codes/batch/host/query-worker 等旧名，与当前 workspace `Cargo.toml:3-23` 不一致。 | 用当前 crate 职责替换旧清单，或只链接 ADR-024 与 Cargo metadata，减少双份事实源。 |
| R22-16 | CI 缺生产前端 build 与作业资源边界 | 唯一 workflow `.github/workflows/verify.yml:1-25` 执行 fmt/clippy/test/verify，但无 `npm run build`、`timeout-minutes`、workflow `concurrency`。 | 增加 Vite production build、合理 timeout 与按 ref 取消旧 run 的 concurrency；这是门禁增强，不表示当前 CI 红灯。 |

## 7. 误报剔除

| 候选 | 剔除或限缩理由 |
|---|---|
| “ADR-029 已自动推翻 SQLx finding” | 不采信。后出 ADR 可改变架构，但必须显式取代仍称“核心约束”的 ADR-024；R22-07 同时给出去 SQLx 或修 ADR 两条合法修复路径。 |
| “MCP query 会执行任意写 SQL” | 剔除。虽然 writable tool 可作为 fallback，`crates/ledger-connector-runtime/src/connectors/mcp/mod.rs:176-200` 先调用 `validate_read_only_statement`，不能据此推成任意写。R22-13 仅保留能力判定漂移。 |
| “TIMEOUT retryable 导致自动重复 Deliver” | 剔除。client、task-run 与前端检索未发现自动重试；当前只展示 retryable hint。R22-12 限于预算和重试语义不清。 |
| “String 状态本身违反 ADR” | 剔除。持久化为字符串是正常选择；R22-10 的问题是缺少领域级封闭词汇和统一转移，不是 DB 类型本身。 |
| “taken_at 不参与第二门就是漏洞” | 限缩。重新测量本应产生新时间戳；R22-06 关注的是 backup id 和实际交付内容未绑定。 |

## 8. 已核验通过的不变量

| 不变量 | 证据 |
|---|---|
| workspace crate 依赖无环 | `cargo metadata --format-version 1 --no-deps` 后经 Python DFS，输出 `WORKSPACE_PACKAGES=19`、`CRATE_CYCLES=[]`。 |
| DuckDB 与 AWS SDK 未进入主进程依赖树 | `cargo tree -p ledger --prefix none` 检查输出 `DUCKDB_IN_MAIN=False`、`AWS_SDK_IN_MAIN=False`；SQLx 例外已单列 R22-07。 |
| connector wire 有版本握手保护 | `crates/ledger-connector-protocol/src/protocol.rs:18-57`。 |
| Tauri IPC 单一生成面与 wrapper 一致 | Python 规范化比对输出 `DECLARED=73`、`DECLARED_WIRES=73`、`API_WRAPPERS=73`、`MISSING_WRAPPERS=[]`、`ORPHAN_WRAPPERS=[]`、`DIRECT_INVOKE_OUTSIDE_BINDINGS=[]`。 |
| TransformRunner 注入方向正确 | workspace executor 只依赖 trait：`crates/ledger-workspace/src/executor/mod.rs:19-30`；Tauri runner 是实现端，未形成 workspace→Tauri 反向依赖。锁所有权问题另记 R22-01。 |
| review action 有显式状态机白名单 | `crates/ledger-workspace/src/transform/review.rs:160-185` 对当前状态与 action 做穷尽匹配，不是任意字符串改写。 |
| R21-01 已修复 | Resolution filters 改为 `resolution_pending/resolved`：`src/features/dataset/review-panel.tsx:17-20`；effect 包含 phase：`src/features/dataset/review-panel.tsx:115-140`。 |
| R21-03 已修复 | 非 Resolved 状态会移除历史 override：`crates/ledger-workspace/src/transform/review.rs:306-315`。 |
| R21-04 已修复 | 无 filter 的 preview 也会替换派生状态：`crates/ledger-workspace/src/transform/preview.rs:35-79`。 |
| R21-05 已修复 | 当前前端测试使用新 EntryAction 与 counts：`src/features/dataset/review-panel.test.tsx:21-38,68-112`；`npm run verify` 全绿。 |

## 9. 覆盖率清单

| 领域 | 已审 | 未审 / 限制 |
|---|---|---|
| crate 与模块边界 | workspace 依赖图、ADR-024/029/040、TransformRunner 注入 | 第三方 crate 内部实现 |
| Tauri IPC | command registry、bindings、api wrappers、直接 invoke 扫描 | 操作系统 WebView 的私有行为 |
| DAG runtime | preview/start/next、锁、resume、failed_nodes、Transform runner | 真实 Docker daemon 下的容器网络与镜像供应链 |
| 数据存储 | SQLite 项目 key、Parquet 内容寻址、diff/extraction 删除 | 大规模并发与真实崩溃恢复 |
| Deliver / Restore | dry-run、backup、第二门、审批与 reviewed subset | 真实 PostgreSQL/Snowflake/MCP 服务的事务行为 |
| Agent context | 显式文件读取与项目路径 containment | 模型提供方内部数据处理 |
| Tabular | client timeout、wire 类型、主进程依赖隔离 | 大数据量 DuckDB 性能 |
| 前端 | review panel、状态过滤、测试、错误重试展示 | 浏览器视觉回归与完整 E2E |
| 门禁与文档 | npm/Rust gates、CI、README、上一轮 findings | release 打包、签名、安装升级 |

本轮未把生成物、scripts 或 migrations 整体当作“未读即无问题”；只在其进入上述主链路时检查。所有负面结论均限于实际列出的路径与探针。

## 10. 修复优先级

| 顺序 | Findings | 原因与验收重点 |
|---|---|---|
| 1 | R22-01 | 先恢复实际 Transform 可运行性；以真实 command→runner 路径的不死锁测试验收。 |
| 2 | R22-02、R22-04、R22-05 | 恢复项目与产物隔离；分别用 `..` 越界、同 basename、多记录共享 hash 的阴性/回归测试验收。 |
| 3 | R22-03、R22-06、R22-08 | 闭合备份、审批、review 交付契约；验收必须检查持久化结果和内容 hash，不只看返回成功。 |
| 4 | R22-07 | 做一次明确架构决策：实现回到 ADR，或 ADR 显式演进；随后把决策变成依赖门禁。 |
| 5 | R22-09 至 R22-16 | 按数据解码、状态机、协议兼容、Deliver 预算、文档与 CI 的顺序补强。 |

修复会话应与本次评审分离；修复后需另开复核轮次，以不变量与阴性对照验证，不能只检查补丁是否存在。

## 11. 台账指针

- 本报告即 round22 时点台账：`.trae/documents/reviews/expert-review-2026-12-08-round22.md`。
- 仓内不存在 `.trae/documents/findings.md`（Glob 无匹配），因此未创建或改写独立 findings 文件。
- 上一轮报告：`.trae/documents/reviews/expert-review-2026-12-07-round21.md`；`R21-01` 至 `R21-05` 引用已用 Grep 确认存在。
- `R21-02` 未标记 fixed，由 `R22-08` 承接；其余上一轮 P1/P2 修复状态见 §8。
- 本报告不提交 commit、不修改 backlog；后续修复 commit 与回归测试指针应由后续台账追加，而非改写本快照。
