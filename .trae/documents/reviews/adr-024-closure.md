# ADR-024 收口评审档案

**日期**: 2026-11-28
**范围**: ADR-024「crate 重组」从实现偏差到完整收口的三轮评审
**最终 HEAD**: `1cec804`（dev 分支）

---

## 背景

ADR-024 按域拆分 17 个 crate，经历 12 步迁移。本档案记录三轮专家评审发现的偏差及修复过程，作为收口证据。

---

## Round 7 — 编译门禁失效（HEAD `d22dcf8`）

**结论不成立**：lib 编译通过（0 errors），但 test 编译门禁完全破裂——**41 个 test 编译错误**分散在 11 个文件中。

| 错误类型 | 数量 | 根因 |
|----------|------|------|
| E0053 trait 签名不兼容 | 30 | Step 8 拆 ConnectorClient 后，错误类型从 DataError 改为 ConnectorClientError，test stub 未同步 |
| E0425 RESULT_FILE/MANIFEST_FILE 找不到 | 9 | Step 5 dataset 重组后，test 文件未加 use |
| E0432 crate::connector_client 找不到 | 3 | Step 8 拆 crate 后，test 文件仍用旧路径 |
| E0063 SecondGateOutcome 缺 rerun_preview | 2 | test 构造未更新 |
| E0433 rust_xlsxwriter 找不到 | 1 | dev-dependency 未声明 |
| 其他 | 2 | 私有函数移动后 test 引用失效 |

**流程问题**：只跑了 `cargo check`（lib），没跑 `cargo test --no-run`。

---

## Round 8 — ADR 实现偏差（HEAD `d22dcf8`）

**结论**：设计方向正确，主体完成度约 85%。17 个 crate 中 15 个就位，2 个命名偏差；11 条决策链中 9 条落地，2 条未执行。

### 偏差清单

| ID | 严重度 | 问题 |
|----|--------|------|
| R8-01 | P2 | `ledger-workspace` 未创建，仍叫 `ledger-orchestration` |
| R8-02 | P2 | `ledger-agent-tools` 未创建，仍叫 `ledger-tools` |
| R8-03 | **P1** | **`access.rs` 未并入 connector-client**（决策 #1 未执行） |
| R8-04 | P2 | `connector-client` 不依赖 `settings`（ADR 说应该依赖） |
| R8-05 | P2 | 迁移第 12 步「全量验证」未跑通（round7 的 41 错误） |

### 已核验成立的不变量

1. watermark 改名完成（无 cursor 残留）
2. analysis 存储层归 parquet-catalog
3. graph/tasks 归 workbench
4. agent-context 独立（含 sensitive_format）
5. file-reader 独立
6. 主进程零重依赖（sqlx/aws-sdk/duckdb 只在 runtime/engine）
7. parquet-catalog 不反向依赖 workspace

---

## Round 9 — 最终收口复核（HEAD `7ee3f49`）

**结论：ADR-024 已完整收口。**

### 修复历程汇总

| 轮次 | 修复内容 | 结果 |
|------|----------|------|
| 编译修复 | 41 个 test 编译错误 + src-tauri graph 残留 | lib check 0 errors / test compile 0 errors |
| 改名对齐 | `ledger-orchestration`→`ledger-workspace`、`ledger-tools`→`ledger-agent-tools` | 17/17 crate 就位 |
| access.rs 拆分 | 前置解析移到 connector-client；watermark 读取直接调 `get_watermark`（删除 `stored_watermark` 冗余包装） | 决策 #1 落地 |
| 运行时修复 | tabular-client fixture 路径、配置空文件默认、错误码映射 | **342 passed / 0 failed** |

### 最终门禁

| 门禁 | 结果 |
|------|------|
| lib check | 0 errors |
| test compile | 0 errors |
| test run | **342 passed / 0 failed** |

### 关键设计修订（证据驱动）

1. **决策 #1**：access.rs 拆分为二——前置解析（connection/credential/resource）归 connector-client，watermark 读取直接复用 `workbench::watermarks::get_watermark`（不设 `stored_` 前缀的冗余包装）
2. **依赖图**：connector-client → settings 已建立（access.rs 前置解析需要读 connections.json 和 CredentialStore）

---

## 教训

1. **编译门禁 ≠ 测试门禁**：round7 只跑 `cargo check` 导致 41 个 test 编译错误漏网
2. **测试有效性需要阴性对照**：round8 修复后编译通过但运行时失败（断言对象错误、错误码映射错误）
3. **命名轴要正确**：`stored_watermark` 的 `stored` 是冗余前缀——watermark 本来就是持久化状态
4. **不要用"横跨两域"逃避拆分**：access.rs 横跨 connector-client 和 workbench，但正确做法是按职责拆分，不是留在中间层
