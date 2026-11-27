# expert-review 2026-11-28 round6（plan scope：ADR-022 分项契约 + ADR-023 改名归位）

## 1. 锚点

| 字段 | 值 |
| --- | --- |
| branch | dev |
| HEAD | edf9017 |
| 工作树 | dirty（本轮全部改动未提交） |
| 时间 | 2026-11-28 04:45 CST |
| 范围 | plan scope：评审 ADR-022 + ADR-023 两条决策的实施是否落地、是否自洽 |

## 2. 主张判定表

| # | 主张 | 判定 | 依据（file:line） |
| --- | --- | --- | --- |
| C1 | 三契约加三分项字段（Option<u64>） | 成立 | [connector.rs L85+](file:///Users/worldzhy/src/ledger/crates/ledger-connector-host/src/connector.rs#L85)、[protocol.rs L322+](file:///Users/worldzhy/src/ledger/crates/ledger-connector-protocol/src/protocol.rs#L322)、[types/write_back.rs L108+](file:///Users/worldzhy/src/ledger/crates/ledger-core/src/data/types/write_back.rs#L108) |
| C2 | postgres 8 策略按填值表填值 | 成立 | [write_back.rs](file:///Users/worldzhy/src/ledger/crates/ledger-connector-host/src/connectors/postgres/write_back.rs) 14 个 Outcome 构造点全量填值 |
| C3 | sqlite 2 实现策略填值 | 成立 | [sqlite/write_back.rs](file:///Users/worldzhy/src/ledger/crates/ledger-connector-host/src/connectors/sqlite/write_back.rs) UpdateListed/InsertListed dry-run+execute 全填 |
| C4 | upsert dry-run 加 count_query 预查拆分 | 成立 | [postgres/write_back.rs L442-490](file:///Users/worldzhy/src/ledger/crates/ledger-connector-host/src/connectors/postgres/write_back.rs#L442-L490) |
| C5 | second_gate_passes 改三元组对比 | 成立 | [orchestration/write_back.rs L74-78](file:///Users/worldzhy/src/ledger/crates/ledger-orchestration/src/write_back.rs#L74-L78) |
| C6 | Blocked 携带 drifted_fields（orchestration 算） | 成立 | [orchestration/write_back.rs L92-105](file:///Users/worldzhy/src/ledger/crates/ledger-orchestration/src/write_back.rs#L92-L105) |
| C7 | WriteBackRecord.rerun_affected_rows 改为 rerun_preview | 成立 | [types/write_back.rs L146-147](file:///Users/worldzhy/src/ledger/crates/ledger-core/src/data/types/write_back.rs#L146-L147) |
| C8 | ledger-data → ledger-orchestration 改名 | 成立 | grep 全 workspace 无残留；git mv 保历史 |
| C9 | tools 越界编排下沉 | **部分成立** | drifted_fields 计算已下沉（C6），但 WriteBackRecord 落盘仍在 tools（见 F1） |
| C10 | 前端 stable 渲染分项、blocked 渲染对比表 | 成立 | [write-back-approval-section.tsx](file:///Users/worldzhy/src/ledger/src/features/conversation/write-back-approval-section.tsx) |
| C11 | 全量测试通过 | 成立 | cargo test --workspace 全绿；npm test 9 passed |

## 3. 新发现问题

### F1（P2）：WriteBackRecord 落盘未按 ADR-023 承诺下沉

**证据**：[tools/data/write_back.rs L455-462](file:///Users/worldzhy/src/ledger/crates/ledger-tools/src/tools/data/write_back.rs#L455-L462) 仍在 tools 内构造 `ledger_core::WriteBackRecord` 并落盘。

**ADR-023 影响节原文**：「WriteBackRecord 落盘在 orchestration 内完成」。

**实际**：只下沉了 drifted_fields 计算，record 构造 + 落盘仍在 tools。ADR-023 承诺的归位不完整。

**严重性**：P2。当前功能正确，但界线仍模糊——下次有人加 record 相关逻辑还得猜落在哪层。

**修复方向**：把 record 构造 + 落盘下沉到 orchestration 的 execute_with_second_gate 完成态，tools 只传参数拿结果。

### F2（P2）：rerun_preview 存的是 approved clone，语义不精确

**证据**：[tools/data/write_back.rs L458](file:///Users/worldzhy/src/ledger/crates/ledger-tools/src/tools/data/write_back.rs#L458) `rerun_preview: Some(pending.approved_preview.clone())`。

**问题**：second gate 实际跑了 rerun dry-run（[orchestration L90](file:///Users/worldzhy/src/ledger/crates/ledger-orchestration/src/write_back.rs#L90)），拿到了 rerun preview。但落盘时存的是 approved clone，不是 rerun 结果。

**当前正确性**：gate 通过时 approved == rerun，clone approved 数值上等于 rerun。语义上不精确——若未来 gate 逻辑变化（如部分通过），这里会静默存错值。

**严重性**：P2。当前 gate 通过才走到这，数值正确；但语义不精确是隐患。

**修复方向**：execute_with_second_gate 返回 Executed 时携带 rerun preview，tools 落盘用真实 rerun 值。

### F3（P2）：前端 blocked 渲染无测试覆盖

**证据**：[approval-card.test.tsx](file:///Users/worldzhy/src/ledger/src/features/conversation/approval-card.test.tsx) 4 个测试全部走 stable 路径。mockRerun（[write-back-approval-section.tsx L407](file:///Users/worldzhy/src/ledger/src/features/conversation/write-back-approval-section.tsx#L407)）总返回 `drifted: false`，从未触发 blocked 路径。

**问题**：`renderDriftBreakdownRows`（blocked 对比表）无测试覆盖。这是本轮新增的核心 UI 逻辑。

**严重性**：P2。UI 正确性未被测试验证。

**修复方向**：加一个 blocked 路径的渲染测试。

### F4（已知状态，非 finding）：upsert execute 分项仍为 None

ADR-022 明确标注选 C（before/after 对比回填）未实施。当前 upsert execute 填 None，WriteBackRecord 的分项来自 approved clone（dry-run 推理值）。这是已知挂起项，不是缺陷。

## 4. 已核验通过的不变量

1. **三契约字段一致**：connector Outcome → protocol Response → core Preview 三处分项字段名与 Option 语义一致，无命名漂移。
2. **预查 count SQL 正确**：upsert dry-run 的 `SELECT COUNT(*) WHERE (keys) IN (...)` 复用 UpdateListed 既有 count_query 模式，无新方言耦合。
3. **gate 三元组对比可拦住 swap**：`(10,5,2) vs (8,7,2)` 任一分项不等即返回 Blocked，逻辑正确。
4. **改名无残留**：grep 全 workspace 无 `ledger-data`/`ledger_data` 字样（历史 .md 不改，符合时点快照原则）。
5. **后端编译 + 测试全绿**：cargo check --workspace 通过，cargo test --workspace 全绿。

## 5. 结论

**整体判定**：ADR-022 分项契约实施正确、自洽。ADR-023 改名完成，但编排归位不完整（F1：record 落盘仍在 tools）。

**3 条 P2**：F1 归位不完整、F2 语义不精确、F3 前端 blocked 无测试。无 P0/P1。

**建议**：F1/F2 在下个里程碑（选 C 实施）一并修正——execute_with_second_gate 返回真实 rerun preview 并下沉 record 落盘。F3 补一个 blocked 测试。
