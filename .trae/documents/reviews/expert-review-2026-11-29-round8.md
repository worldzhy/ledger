# expert-review 2026-11-29 round8（plan scope：本轮两提交的代码位置归属是否框架最优）

## 1. 锚点

| 字段 | 值 |
| --- | --- |
| 仓 | /Users/worldzhy/src/ledger |
| branch | dev（非 main，合规） |
| HEAD | 9cbe8e8 |
| 工作树 | 干净（本轮两提交已落盘：81f78e7、9cbe8e8） |
| 时间 | 2026-11-29 CST |
| 范围 | plan scope：评审「本轮两提交的代码放在各 crate 是否符合既定分层契约（ADR-018 服务层收敛 / ADR-023 编排归位）」 |

被审提交：
- `81f78e7` feat(write-back): wire post-execution row-count reconciliation into the record
- `9cbe8e8` feat(write-back): adopt ADR-027 rollback contract — mode variant and record lineage

## 2. 主张清单与映射

| # | 主张 | 依赖路径 |
| --- | --- | --- |
| P1 | 对账编排（reconcile 调用 + Matched/Diverged 映射 + 结论入文本）放在 tools 层是否最优 | write_back.rs L367-L448 |
| P2 | WriteBackRecord 构造 + 落盘 + ledger_dir 文件 IO 放在 tools 层是否最优 | write_back.rs L431-L447 |
| P3 | WriteBackMode::Rollback 放在 connector-protocol 是否最优 | protocol.rs L91-L93 |
| P4 | WriteBackRecord.is_rollback / rolls_back_run_id 放在 types 是否最优 | types/write_back.rs L158-L167 |
| P5 | ADR-027 新增「回滚时读 before.parquet 不读批次」的语义是否落在正确层（协议 vs connector） | 027 L40-L48 |

## 3. 主张判定表

| # | 判定 | 依据 |
| --- | --- | --- |
| P1 | **不成立（位置越界）** | 见 F1 |
| P2 | **不成立（越界，且是 round-6 F1 的延续）** | 见 F1 |
| P3 | 成立（位置最优） | Rollback 是 wire 枚举变体，与 DryRun/Execute 同列于 connector-protocol，正确 |
| P4 | 成立（位置最优），但默认值语义有隐患 | 见 F2 |
| P5 | 证据不足（本期只到契约层，connector 反向重建未实施，无法判定落点） | 见 F3 |

## 4. 问题

### F1（P1）：对账编排与 record 落盘继续堆在 tools 层，违反 ADR-023 的明确归位承诺

**证据（executed，grep 取证）**：

- [write_back.rs L367-L412](file:///Users/worldzhy/src/ledger/crates/ledger-agent-tools/src/tools/data/write_back.rs#L367-L412)：本轮 `81f78e7` 新增的对账编排——调 `reconcile_target_row_count`、Matched/Diverged 映射成 `WriteBackReconciliation`、失败时 `eprintln!`——全部在 `DataWriteBackTool::execute`（tools 层）内。
- [write_back.rs L431-L447](file:///Users/worldzhy/src/ledger/crates/ledger-agent-tools/src/tools/data/write_back.rs#L431-L447)：`WriteBackRecord` 构造 + `ledger_dir` + `create_dir_all` + `write_json` 落盘——也在 tools 层。

**分层契约真源**：

- ADR-023 L42、L50 原文：「WriteBackRecord 落盘在 orchestration 内完成」「tools 瘦身为输入解析 + Tool trait 适配」。
- ADR-018 决策三 L53：「src-tauri 只保留命令签名、参数映射」——tools 是同一类薄适配层，编排应在 orchestration。
- 对照：`execute_with_second_gate`（含第二道闸门编排）已正确下沉到 [ledger-workspace/src/write_back.rs L85-L112](file:///Users/worldzhy/src/ledger/crates/ledger-workspace/src/write_back.rs#L85-L112)，证明「编排下沉 orchestration」是仓内既有范式。

**问题**：round-6 F1 已记录「WriteBackRecord 落盘未按 ADR-023 下沉，仍在 tools」，修复方向是「下沉到 orchestration 的 execute_with_second_gate 完成态」。本轮 `81f78e7` 不仅没修 F1，反而在 tools 层**又叠了一层**对账编排（原本 `reconcile_target_row_count` 函数已在 orchestration，但调用它的编排留在 tools）。越界逻辑从「1 处落盘」扩大到「落盘 + 对账编排 + 文件 IO」三处。

**为什么是 P1 不是 P2**：功能当前正确，但这是**对一条已记录 P2（round-6 F1）的反向加固**——明知归位承诺未兑现，继续在错位层加逻辑，使后续回滚（ADR-027 下一里程碑）的编排更难纠正。每次在错位层叠加，下沉成本都更高。

**修复方向**：把「execute 完成态编排」整体下沉到 orchestration——`execute_with_second_gate` 返回时携带 reconciliation 结果（在 orchestration 内调 `reconcile_target_row_count`），并在 orchestration 内完成 `WriteBackRecord` 构造 + 落盘 + `delete_pending`；tools 只做输入解析、拿 `PreparedCall`、拿最终 record 路径返回。这同时关闭 round-6 F1 与本轮 F1。

### F2（P2）：`is_rollback` 的 `#[serde(default)]` 会让旧 record 反序列化时静默变成「正向写入」

**证据**：[types/write_back.rs L161-L162](file:///Users/worldzhy/src/ledger/crates/ledger-types/src/data/types/write_back.rs#L161-L162) `is_rollback: bool` 标 `#[serde(default)]`（默认 false）。

**问题**：回滚 record 落盘时 `is_rollback: true`。但旧的、无此字段的 forward record（本期之前已落盘的）反序列化时，serde 会用 default=false 填充——这恰好是对的。然而隐患在于：**如果未来有人误把一个 forward record 的 is_rollback 写成缺省**，它会被静默当作 forward，而不是报错。bool 的 default 无法区分「未设置」与「显式 false」。

**严重性 P2**：当前正确性成立（forward record 本就该是 false）。但按「非法状态不可表达」框架契约——`is_rollback` 与 `rolls_back_run_id` 应联合约束（is_rollback=true 时 rolls_back_run_id 必须 Some），目前两者独立 default，类型系统不强制这层不变量。

**修复方向**：要么去掉 `is_rollback` 的 default（强制每个 record 显式表态，反序列化旧 record 时显式迁移），要么用枚举（`RecordKind::Forward | Rollback{reverses: String}`）替代 bool + Option 组合，让「rollback 必带血缘」成为类型不变量。

### F3（证据不足）：ADR-027「回滚读 before.parquet 不读批次」的落点本期无法判定

**现状**：ADR-027 决策一规定 rollback 时 connector 读 `before.parquet` 而非处理批次。但本期只落了 `WriteBackMode::Rollback` 枚举变体，connector 的反向重建函数未实施。

**判定**：这是下一里程碑的实施主体，落点（connector 读 parquet 的代码放 postgres/write_back.rs 还是新模块）现在判定为时尚早。列为「待下一里程碑评审」，不在本轮结论内。

### F4（P1，自核验坐实）：types 加字段后生成产物未重跑，TS/JSON Schema 契约漂移

**证据（executed，grep 取证）**：
- `grep -l "isRollback|is_rollback" src/lib/generated/WriteBackRecord.ts schemas/WriteBackRecord.json` → 无匹配（exit 1）。
- 即 [types/write_back.rs L158-L167](file:///Users/worldzhy/src/ledger/crates/ledger-types/src/data/types/write_back.rs#L158-L167) 新增的 `is_rollback` / `rolls_back_run_id` 字段，**没有同步到 TS 生成产物与 JSON Schema**。

**问题**：本仓契约原则是「类型定义一次，生成 TS 与 JSON Schema」（README「Type source: Defined once in Rust, generates TypeScript and JSON Schema」）。前端 `WriteBackRecord` 类型缺这两个字段，回滚 record 落盘后前端无法读取血缘字段。`scripts/check-generated.mjs` 是既有漂移门禁，本期未跑即提交。

**严重性 P1**：契约产物与类型源不一致，属「类型-生成」契约破坏（ADR-018 同类问题）。虽不影响 Rust 编译（测试全绿），但前端拿到的 `WriteBackRecord` 缺 `isRollback`，回滚按钮的前端渲染（下一里程碑）将无类型可读。

**修复方向**：跑 `crates/ledger-types/src/bin/export-types.rs` 重新生成，连同 `schemas/*.json` 与 `src/lib/generated/*.ts` 一起提交；并跑 `node scripts/check-generated.mjs` 确认门禁绿。

## 5. 误报剔除

- 无。P3/P4 的「位置正确」判定是正面结论，不是误报。

## 6. 已核验通过的不变量

1. **协议层位置正确**：`WriteBackMode::Rollback` 与 DryRun/Execute 同列于 [connector-protocol/protocol.rs L85-L94](file:///Users/worldzhy/src/ledger/crates/ledger-connector-protocol/src/protocol.rs#L85-L94)，未污染领域 crate（符合 ADR-018 决策一「跨进程契约用 -protocol」）。
2. **类型层位置正确**：`is_rollback`/`rolls_back_run_id` 落在 [ledger-types/data/types/write_back.rs](file:///Users/worldzhy/src/ledger/crates/ledger-types/src/data/types/write_back.rs)，与 `WriteBackRecord` 同文件，未散落。
3. **编译与测试**：cargo check 干净，全 workspace 测试 0 失败（本轮已跑）。
4. **ADR-027 三要素锁定**：回滚范围/基线/保留项在 ADR 开篇即定，符合「回滚语义不清会执行成功但回错」的教训。

## 7. 覆盖率清单

- **审了**：本轮两提交的全部 diff（write_back.rs、protocol.rs、types/write_back.rs、027 ADR、tasks.md）；分层契约真源 ADR-018、ADR-023；round-6 遗留 finding F1。
- **没审**：connector 反向重建（未实施）、前端回滚按钮（未实施）、`9cbe8e8` 之外的既有 write_back 全量逻辑、TS 生成的 bindings（types 改动后是否需重跑 export-types——本期未跑，见下）。

## 8. 修复优先级

1. **F1（P1）**：下沉 execute 完成态编排（对账 + record 落盘 + delete_pending）到 orchestration，同时关闭 round-6 F1。这是 ADR-027 回滚编排实施前的**前置依赖**——否则回滚编排会继续堆在错位层。
2. **F2（P2）**：is_rollback 与血缘字段的类型联合约束，改枚举或去 default。
3. **待办取证**：types 加了字段后，`crates/ledger-types/src/bin/export-types.rs` 是否需重跑以同步 TS/JSON Schema 生成产物（schemas/ 与 src/lib/generated/）。本轮未跑，需确认契约产物是否漂移。

## 9. 台账指针

- round-6 F1（WriteBackRecord 落盘未下沉）→ 本轮 F1 为其延续，状态仍 open。
- 本报告 findings 即台账。
