# 031 DeliverContext 分层：execute 输入与 dry-run 附加参数分离

- 状态：已定稿（2026-11-30）
- 日期：2026-11-30
- 相关：ADR-019（写回计划与两道闸门）、ADR-028（任务单向性）、ADR-030（Deliver 系统层命令名）
- 依据：2026-11-30 用户拍板

## 背景

当前 `DeliverParams` 是一个扁平 struct（[ledger-workspace/src/deliver.rs:22-34]）：

```rust
pub struct DeliverParams<'a> {
    pub connection: &'a Connection,     // 已解析的连接
    pub auth: &'a str,                 // 凭据
    pub plan: &'a DeliverPlan,          // 逻辑计划
    pub batch_dir: &'a Path,            // 要写入目标表的 Parquet 行集目录
    pub snapshot_dir: Option<String>,   // 写回前是否备份目标表行集
}
```

痛点：

1. **四个轴混在一个扁平 struct**：端点（connection + auth）、计划（plan）、输入行集（batch_dir）、副作用（snapshot_dir）是四个不同抽象层，命名维度不统一（`batch` 是业务词，`snapshot` 是机制词，`connection` 是技术词）。
2. **副作用混进 execute 输入**：`snapshot_dir` 只在 dry-run 时使用（execute 不存留底），但当前两个函数签名都收整个 `DeliverParams`，execute 被迫收一个它不用的字段。
3. **命名不同轴**：`batch_dir`（输入轴）与 `snapshot_dir`（副作用轴）用了不同概念维度，违反命名宪法"同一层一种拼法"。

## 决策

### 决策一：DeliverContext = execute 与 dry-run 的共用输入

```rust
/// 写回执行的输入——execute 和 dry-run 共用
pub struct DeliverContext {
    /// 端点轴：已解析的连接 + 凭据
    pub endpoint: ResolvedEndpoint,
    /// 计划轴：写什么（目标表、策略、列映射）
    pub plan: DeliverPlan,
    /// 输入轴：要写入目标表的 Parquet 行集目录
    pub rows: ResolvedRows,
}
```

- `endpoint`：把 `connection: &Connection` + `auth: &str` 两个已解析的端点字段归组为 `ResolvedEndpoint`，表达"连到哪 + 怎么认证"。
- `rows`：把 `batch_dir` 改名 `rows`，表达"要写入目标表的行集"——系统层中性命名，不绑定来源（extraction 产物或 backup 还原）。

### 决策二：DryRunOptions = dry-run 的附加参数

```rust
/// dry-run 的附加参数——只有 dry-run 才需要
pub struct DryRunOptions {
    /// 写回前是否备份目标表即将被改动的行；备份目录由后端约定
    pub should_backup: bool,
}
```

- `should_backup`：把 `snapshot_dir: Option<String>` 改为 `should_backup: bool`。目录路径是后端约定常量（对齐 ADR-029 的 `parquet/` blob store），调用方不需要传目录。
- `should_*` 前缀：Rust bool 命名惯例，表达"要不要做"的开关语义。

### 决策三：函数签名

```rust
// dry-run：需要 DeliverContext + DryRunOptions
pub async fn dry_run(
    client: &dyn ConnectorClient,
    context: &DeliverContext,
    options: &DryRunOptions,
) -> Result<DeliverPreview, DataError>

// execute：只需要 DeliverContext
pub async fn execute(
    client: &dyn ConnectorClient,
    context: &DeliverContext,
) -> Result<u64, DataError>

// 第二道闸门：dry-run + execute 链式
pub async fn execute_with_second_gate(
    client: &dyn ConnectorClient,
    context: &DeliverContext,
    approved: &DeliverPreview,
) -> Result<SecondGateOutcome, DataError>
```

## 命名对照

| 旧 | 新 | 说明 |
|----|----|------|
| `DeliverParams { connection, auth, plan, batch_dir, snapshot_dir }` 扁平 | `DeliverContext { endpoint, plan, rows }` + `DryRunOptions { should_backup }` | 分层 |
| `connection: &Connection` + `auth: &str` | `endpoint: ResolvedEndpoint` | 端点轴归组 |
| `batch_dir: &Path` | `rows: ResolvedRows` | 系统层中性命名 |
| `snapshot_dir: Option<String>` | `should_backup: bool` | 目录路径由后端约定 |

## 影响

- `ledger-workspace/src/deliver.rs`：`DeliverParams` → `DeliverContext` + `DryRunOptions`；`dry_run` / `execute` / `execute_with_second_gate` 签名改。
- `ledger-connector-protocol/src/protocol.rs`：wire 字段 `batch_dir` → `rows_dir`；`snapshot_dir` → `should_backup`（breaking）。
- `ledger-connector-runtime/`：connector.rs / dispatch.rs / postgres/mutate.rs / sqlite/mutate.rs 同步。
- `ledger-agent-tools/src/tools/business/orchestration/deliver.rs`：调用方适配。

## 与 ADR-029 的关系

本 ADR 只管 data plane 类型组织。磁盘路径统一（`parquet/` blob store）与 backup 表结构由 ADR-032 决策。
