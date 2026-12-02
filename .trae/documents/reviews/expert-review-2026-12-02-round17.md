# Expert Review — Crate Boundary Cleanliness

- **Round**: 17（前一轮 expert-review-2026-12-02-round16.md）
- **Scope**: crates 边界整洁度（非 security 非 plan，模块边界专项）
- **日期**: 2026-12-02
- **方式**: 依赖图取证 + ADR-024 对照 + 反驳轮

## §1 锚点

| 字段 | 值 |
|---|---|
| 分支 | dev ✓ |
| HEAD | `1382683` |
| 工作树 dirty | 6 个文件（backlog.md, Cargo.lock, crates/ledger-workspace/{Cargo.toml, src/executor.rs, src/lib.rs, src/sql_safety.rs}） |
| 评审开始 | 2026-12-02 15:56 CST |
| 评审结束 | 2026-12-02 ~16:10 CST |
| 并行会话 | `ledger-workspace` 有在途改动，涉及该 crate 的 finding 标 **provisional** |

## §2 范围与方法

**Scope**: workspace 级，聚焦 crates 目录（17 个 Rust crate）+ src-tauri 宿主。

**方法**:
1. 手工拼依赖图（cargo 不在 PATH，直接读所有 Cargo.toml）
2. ADR-024 作为边界契约对照
3. grep 取证所有 `use ledger_*::` 调用点 + `sqlx::` + `ledger_tabular_engine::`
4. 子代理并行审计 4 个疑点 + 反驳轮
5. cycle 检查（cargo 不跑，手工拓扑排序）

**排除**:
- 前端 TypeScript 代码（src/）
- 生成物（schemas/*.json、src-tauri/binaries/）
- 第三方依赖内部结构（只看 ledger-* crate 间）

**Cycle 检查结论**：✓ 无循环依赖。拓扑分层清晰（见 §8 正面不变量）。

## §3 结论摘要

**维度评分**（1-5，5=最优）:

| 维度 | 评分 | 说明 |
|---|---|---|
| 分层清晰度 | 4/5 | ADR-024 设计稿清晰且大部分已落地；实际依赖方向无 cycle |
| 边界隔离 | 3/5 | 代码边界正确（生产代码不碰重依赖），但 Cargo.toml 配置泄漏了 2 处 |
| 宿主装配整洁度 | 2/5 | src-tauri 绕过 ledger-app 直接装配 5 个底层 crate |
| adapter 层肥大度 | 3/5 | ledger-agent-tools 同时依赖 6 个底层 crate，是耦合点 |
| 重依赖隔离 | 3/5 | sqlx 和 duckdb 在**源码层**隔离正确，但 Cargo.toml 声明错误导致 release build 仍会链接 |

核心发现：**代码写得干净，Cargo.toml 声明没跟上**——生产代码里没有越界调用，但两处 Cargo.toml 把测试专用依赖放成了生产依赖，导致 ADR-024 的"主进程不链接重依赖"硬约束在 release build 下不成立。另外 src-tauri 宿主装配层边界模糊。

## §4 P0

无。

## §5 P1

### R17-01: ledger-workspace Cargo.toml 把 ledger-tabular-engine 声明为生产依赖

- **仓**: crates/ledger-workspace
- **severity**: P1（违反 ADR-024 硬约束；在途改动 provisional）
- **暴露面**: source + artifact（release build 的主进程 binary 会链接 duckdb native library）
- **可达性**: build-time 配置泄漏，任意 `cargo build --release` 都会触发
- **状态**: open

**证据**:

```
file: crates/ledger-workspace/Cargo.toml:L13
```

```toml
ledger-tabular-engine = { path = "../ledger-tabular-engine" }  # [dependencies] 块内
```

**代码层事实**: workspace 源码中所有 7 处 `ledger_tabular_engine::sql::run_executor_sql` 调用（executor.rs:L1193, 1874, 2139, 2306, 2380, 2442, 2548）均在 `#[cfg(test)] mod tests` 块内（executor.rs:L1104 起）。生产代码零调用。

**架构影响**: tabular-engine 声明了 `duckdb = { bundled, parquet }` 重依赖。如果放在 [dependencies] 而非 [dev-dependencies]，cargo 在 release build 时仍会编译并链接 duckdb native library。ADR-024 硬约束 "主进程不链接 sqlx / aws-sdk / duckdb" 因此在 release build 下被违反。

**修复方向**: 把 `ledger-tabular-engine` 从 [dependencies] 移到 [dev-dependencies]。

---

### R17-02: ledger-workspace Cargo.toml 把 sqlx 声明为生产依赖

- **仓**: crates/ledger-workspace
- **severity**: P1（与 R17-01 同类；在途改动 provisional）
- **暴露面**: source + artifact（release build 的主进程 binary 会链接 sqlx）
- **可达性**: build-time 配置泄漏
- **状态**: open

**证据**:

```
file: crates/ledger-workspace/Cargo.toml:L20
```

```toml
sqlx = { version = "0.8", default-features = false, features = ["runtime-tokio", "sqlite"] }
```

**代码层事实**: workspace 源码中所有 `sqlx::query` 调用（deliver.rs:L1072, L1080；dag.rs:L808）均在 `#[tokio::test]` 或 `#[cfg(test)]` 块内。生产代码通过 ledger-db（SqlitePool 通过依赖树间接可用）访问 SQLite，不直接 import sqlx。

**架构影响**: sqlx 在 workspace 中被**直接声明一次** + 通过 ledger-db 被**间接再依赖一次**。同一条重依赖路径重复声明，且 SQL 访问统一入口应该是 ledger-db。

**修复方向**: 把 sqlx 从 [dependencies] 移到 [dev-dependencies]；保留通过 ledger-db 的间接路径。

---

### R17-03: src-tauri 宿主绕过 ledger-app 边界直接装配底层 crate

- **仓**: src-tauri
- **severity**: P1（宿主装配层边界模糊）
- **暴露面**: live（正式 Tauri binary）
- **可达性**: build-time
- **状态**: open

**证据**:

```
file: src-tauri/Cargo.toml:L24-L34  vs  crates/ledger-app/Cargo.toml:L6-L13
```

src-tauri 直接依赖的 ledger-* crate：
- ledger-types ✓ 基础层
- ledger-error-codes ✓ 基础层
- ledger-app（边界层，但只用了 build_snapshot / RunService）
- ledger-agent-runtime
- ledger-agent-tools
- **ledger-settings** ← ledger-app 不依赖
- **ledger-workspace** ← ledger-app 虽然依赖，但 src-tauri 也直接依赖
- **ledger-connector-client** ← ledger-app 不依赖
- **ledger-oauth** ← ledger-app 不依赖
- **ledger-parquet-catalog** ← ledger-app 不依赖
- **ledger-db** ← ledger-app 不依赖

ledger-app 自身暴露的 API 只有 7 项（Error, build_snapshot, cleanup_stale_staging, ProjectService, SnapshotRequest, report_covers, RunEnvironment, RunService）。src-tauri 在 `src/data.rs` 中直接调用 `ledger_workspace::executor::execute_graph`（data.rs:L525），在 `src/lib.rs` 中 AppState 直接持有 `ledger_connector_client::ConnectorClient`（lib.rs:L31）。

**架构影响**: ledger-app 注释声明它是 "application service layer (ADR-018 decision three)"，意图是让 IPC 层保持薄适配器。但实际结果是 ledger-app 只覆盖了"run orchestration"和"project snapshot"两个窄域，settings/oauth/db/connector 四个域完全绕过了它。边界层形同虚设——要么让 ledger-app 成为真正的全量装配层，要么坦诚它只是一个 run/project 服务层，宿主直接装配其他域是设计决策。

**修复方向**: 二选一（**决策点，不代决**）：
1. 让 ledger-app 成为真正的宿主装配层：所有宿主需要的 crate 都从 ledger-app re-export 出来（settings/oauth/db/connector），src-tauri 只依赖 ledger-app + 最底层 types/error-codes
2. 承认 ledger-app 只管 run/project：移除它的 "application service layer" 注释或改名为更窄的定位；src-tauri 继续直接装配是可接受的（但需要 ADR 记录这个决策）

## §6 P2

### R17-04: ledger-agent-tools 是 fat adapter，同时依赖 6 个底层 crate

- **仓**: crates/ledger-agent-tools
- **severity**: P2（耦合度偏高但属于 adapter 层天性）
- **暴露面**: source
- **状态**: open

**证据**:

```
file: crates/ledger-agent-tools/Cargo.toml:L6-L17
```

ledger-agent-tools 依赖：ledger-types, ledger-error-codes, ledger-workspace, ledger-parquet-io, ledger-parquet-catalog, ledger-connector-protocol, ledger-settings, ledger-connector-client, ledger-agent-context, ledger-db

错误转换层（error.rs:L106-L145）显式处理了 `ledger_parquet_catalog::CatalogError`、`ledger_settings::SettingsError`、`ledger_connector_client::ConnectorClientError`、`ledger_agent_context::ContextError`、`ledger_db::DbError`。

**判断**: agent-tools 是 agent runtime 的工具适配器层，它需要把 agent 的工具请求路由到底层各 crate——这种跨域耦合在 adapter 层有其合理性。但 10 个 ledger-* 依赖 + 完整错误映射意味着任何底层 crate 的 API 变动都需要 tools 同步改一遍。如果未来某个 crate 被替换，tools 是需要跟着改的耦合点。

**修复方向**: 当前阶段可接受；发版前考虑是否需要引入更薄的 capability 抽象层隔离底层变更。

---

### R17-05: 多个 crate 的 lib.rs 完全开放所有内部模块

- **severity**: P2（未显式设 pub(crate)，内部模块泄漏公共 API）
- **暴露面**: source
- **状态**: open

**证据**:

| crate | lib.rs 暴露方式 |
|---|---|
| ledger-types | `pub mod capabilities; pub use capabilities::*;` 全部开放 ✓（设计意图就是这样） |
| ledger-agent-runtime | `pub mod agent; pub mod checks; pub mod deps; pub mod detect; pub mod execute; pub mod image; pub mod selfcheck; pub mod snapshot;` — 10 个内部模块全部 pub |
| ledger-parquet-io | 所有 struct/function 均 pub（无模块嵌套） |
| ledger-settings | functions 都是 pub，但 config/credentials/policy 模块没 pub mod（通过 `ledger_settings::config::*` 访问？） |
| ledger-tabular-engine | `pub mod convert; pub mod diff; pub mod preview; pub mod sql;` — 4 个内部模块全部 pub（sql 模块暴露了 `run_executor_sql` 被 workspace 直接调用） |

**影响**: 编译时 Rust 的 pub 边界就是 crate 对外暴露的唯一防线。完全开放的 crate 内部模块意味着任何下游 crate 都可以绕过公共 API 直接 access 内部实现（虽然 Rust 不会阻止同 workspace 内的任何代码 access）。长期看这会让重构内部模块时需要顾虑公共 API 稳定性。

## §7 误报剔除

| 原 finding | 被推翻理由 |
|---|---|
| ~~R17-01 原始版本：生产代码直接调用 tabular-engine~~ | 反驳轮确认：所有 7 处 `ledger_tabular_engine::sql::run_executor_sql` 调用均在 `#[cfg(test)] mod tests` 块内（executor.rs:L1104 起）。生产代码零直接调用。保留的 finding 性质变为 **Cargo.toml 声明错误**（生产依赖 vs dev-dependencies 放错） |
| ~~R17-02 原始版本：生产代码直接用 sqlx::query~~ | 同上，生产代码零直接 sqlx 调用 |

## §8 已核验通过的不变量

1. **无 cycle**：拓扑排序从 `ledger-error-codes` → `ledger-types` → （parquet-io / connector-protocol / tabular-protocol / settings / connector-client / file-reader / connector-runtime / tabular-engine / agent-context / agent-tools / workspace / agent-runtime / app）→ src-tauri，无任何环。
2. **ledger-db 最底层**：零 ledger-* 依赖，位于分层最底层。合理——SQLite 元数据存储是所有域的基础。
3. **ledger-oauth 最底层**：零 ledger-* 依赖，自包含的 OAuth 2.0 + PKCE 原语层。干净。
4. **ledger-settings 最底层**：零 ledger-* 依赖（但通过 `ledger-workspace/Cargo.toml` 可见有 keyring 目标平台特性——settings 放 target 特定 keyring 是合理的）。
5. **重依赖隔离（源码层）**：sqlx / duckdb / aws-sdk 这三类重依赖的 crate（ledger-db / connector-runtime / tabular-engine），其**生产代码**中没有被任何上层 crate 直接 import。所有跨 crate 调用要么通过 client crate（connector-client / tabular-client）走 spawn 进程模式，要么通过 ledger-db 作为 SQLite 唯一入口。
6. **ledger-file-reader 位置正确**：零 ledger-* 依赖 + 依赖 ledger-types / ledger-error-codes / ledger-parquet-io（下层），读文件的原语层。
7. **ledger-error-codes 零 ledger-* 依赖**：完全自包含的错误码词汇表，最底层 ✓。

## §9 覆盖率清单

**审了**:
- 所有 21 个 Cargo.toml（17 个 crate + src-tauri + 根 workspace）的 ledger-* 依赖声明
- 所有 `lib.rs` 的 pub 边界定义
- 生产代码中对 sqlx / tabular-engine 的直接调用（grep 取证）
- ADR-024（边界契约对照基线）
- workspace Cargo.toml 的 keyring / sqlparser / walkdir 等目标特定依赖

**没审**:
- 第三方 crate 内部结构（只看 ledger-* 间依赖）
- 前端 TypeScript 代码
- 生成物（schemas/*.json 等）
- `images/base/` Dockerfile（与边界无关）

## §10 修复优先级

| 序号 | Finding | 动作 | 理由 |
|---|---|---|---|
| 1 | R17-01 | 把 ledger-tabular-engine 从 workspace 的 [dependencies] 移到 [dev-dependencies] | 修复 ADR-024 硬约束在 release build 下被违反的问题；工作量 1 行 |
| 2 | R17-02 | 把 sqlx 从 workspace 的 [dependencies] 移到 [dev-dependencies] | 消除重复链接；工作量 1 行 |
| 3 | R17-03 | **决策点**：要么让 ledger-app 成为真正装配层，要么更新 ADR-018 / ledger-app 注释承认它只管 run/project | 需要用户拍板，不建议 agent 自行决策 |
| 4 | R17-04 | 当前阶段不排期 | adapter 层天性耦合，产品级重写前收益不明确 |
| 5 | R17-05 | 当前阶段不排期 | Rust 同一 workspace 内的 pub 边界无强制隔离收益 |

## §11 台账指针

本报告不修改 `.trae/documents/findings.md`（专项评审 finding 落在本报告内）。

---

## 补记：Cargo.toml 声明 vs 源码边界的二元陷阱

本次评审的核心教训：**代码层的边界正确 ≠ Cargo.toml 声明层的边界正确**。工作区出现了"两层分裂"——源码里严格遵守了 ADR-024（生产代码不碰重依赖），但 Cargo.toml 把测试专用依赖放成了生产依赖，导致 release build 仍然会链接 duckdb 和 sqlx。

Rust 的 Cargo 把"crate 在 [dependencies]" 视为"任何配置（debug / release / tests）都要编译链接"。`#[cfg(test)]` 只影响源码编译条件，不影响 Cargo 对依赖图的决定。因此 **把测试专用依赖放错 block 是一个 silent bug**——debug 模式下都能跑通（release 没人注意），但架构约束被静默破坏。

这个分裂的根因可能是 ADR-024 收口评审（adr-024-closure.md）时只审了源码层，没审 Cargo.toml 声明层。未来专家评审需要同时审源码调用点和 Cargo.toml 依赖声明块。
