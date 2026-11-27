# 回写控制面链路 - 实施计划

## Task 1: 回写工具 data.write_back（agent 会话内）
- **Status**: `completed`
- **Priority**: high
- **Depends On**: None
- **Description**:
  - 在 `ledger-tools` 新增 `data.write_back` 工具（与 `data.extract` 对称）：输入已处理批次引用 + 目标连接 ID + 目标表名 + `mode: dryRun | execute`。
  - `mode: dryRun` 时返回 `WriteBackPlan` 草稿（匹配键取目标表主键、列映射按同名列）；计划不冻结，仅作审批输入。
  - 复用数据面 prologue（`access::resolve` 解析连接与凭证）；目标表名走连接校验。
  - `Insert` 语义本期返回不支持（见 Assumptions）。
- **Acceptance Criteria Addressed**: AC-1
- **Test Requirements**:
  - `rule` TR-1.1: 工具返回的计划草稿可被审批卡消费；缺目标表时返回 InvalidRequest。证据：ledger-tools 新模块单测。
  - `rule` TR-1.2: `Insert` operation 返回不支持错误码，不构造计划。证据：单测覆盖。

## Task 2: 审批卡受约束编辑与旧预览作废
- **Status**: `in_progress`（前端受约束编辑 + 常驻预检结果块状态机已落地并测试；真实 dry-run 重跑通道待 Task 3 接线）
- **Priority**: high
- **Depends On**: Task 1
- **Description**:
  - 前端审批卡展示计划 + 影响行数 + before-image 摘要；匹配键/列映射下拉选项来自对目标表的 discover 结果（真实列名）。
  - 任何编辑触发「待重跑 dry-run」状态：旧 `WriteBackPreview` 作废，「批准」按钮在重跑完成前不可用。
  - 预检结果为常驻结果块（N==M 绿色、N!=M 红色阻断、待重跑灰色）。
  - 数据面已就绪：`ledger-data::write_back::{dry_run, execute_with_second_gate, reconcile_target_row_count}` 全部可用；`WriteBackRecord` 已挂到 `RunRecord.write_back`。前端只需编排调用 + 渲染。
- **Acceptance Criteria Addressed**: AC-2, AC-6
- **Test Requirements**:
  - `rule` TR-2.1: 状态机覆盖「展示 N → 编辑 → 待重跑（批准禁用）→ 重跑出新 N → 可批准」。证据：前端审批卡组件测试。
  - `rubric` TR-2.2: 结果块常驻性与颜色区分；scale 1-5，锚点 1=toast 一闪、3=卡内可见但关卡丢失、5=常驻且颜色显式；阈值 >=4。证据：组件测试 + 手工验证截图。

## Task 3: 第一道闸门——dry-run 预检编排
- **Status**: `done`
- **Priority**: high
- **Depends On**: Task 1
- **Description**:
  - 控制面（ledger-app 或 ledger-tools 编排层）新增 dry-run 编排：批准计划后构造 `WriteBackRequest{ mode: DryRun, run_kind: WriteBack }`，经 `ConnectorClient` 下发，拿到 `WriteBackPreview{ affected_rows, before_image_path, taken_at }`。
  - `run_kind` 判定唯一来源 = 任务携带 `Some(write_back_plan)`（FR-6）。
  - 预览结果持久化为审批快照的一部分。
  - **落地决策（2026-11-27 用户拍板）**：dry-run 不产生 RunRecord；approved preview + 冻结 plan + source 批次持久化为 `.ledger/write-back-pending/<call-id>.json` 的 `WriteBackPending` 快照，执行时再并入 RunRecord.write_back。
- **Acceptance Criteria Addressed**: AC-3, AC-4
- **Test Requirements**:
  - `rule` TR-3.1: 编排层单测覆盖「携带 write_back_plan 的 run 下发 run_kind=WriteBack」「不携带的 run 无法构造 write_back pass」。证据：编排层单测（`dry_run_maps_response_into_preview_and_stamps_write_back` + `non_write_back_stamp_is_rejected_before_sending`）。
  - `rule` TR-3.2: dry-run 响应正确映射为 `WriteBackPreview` 并持久化。证据：单测（`pending_snapshot_survives_save_read_delete_round_trip`）。

## Task 4: 第二道闸门——执行前重跑 N/M 比对
- **Status**: `pending`
- **Priority**: high
- **Depends On**: Task 2, Task 3
- **Description**:
  - 用户批准预检后点「执行」时，控制面自动重跑一次 dry-run 拿 M；M==N 放行执行，M!=N 阻断并提示行数漂移。
  - 审批快照计划与执行下发计划逐字节一致（执行时不再重查、不接受编辑）。
  - 放行后下发 `mode: Execute, run_kind: WriteBack`，拿到 `written_rows`。
- **Acceptance Criteria Addressed**: AC-3
- **Test Requirements**:
  - `rule` TR-4.1: 编排层单测覆盖「N==M 放行执行」「N!=M 阻断」两条路径。证据：编排层单测。
  - `rule` TR-4.2: 执行下发的计划与审批快照逐字节一致（序列化比对）。证据：单测。

## Task 5: 执行后对账接线（ADR-009 checks）
- **Status**: `pending`
- **Priority**: medium
- **Depends On**: Task 4
- **Description**:
  - 真执行完成后自动触发 ADR-009 项目级 checks（行数守恒等），对账结论写入运行记录。
  - 复用既有 checks 机制（`ledger-engine/src/checks.rs`），不新建对账通道。
- **Acceptance Criteria Addressed**: AC-5
- **Test Requirements**:
  - `rule` TR-5.1: 编排层单测覆盖「执行成功 → 触发 checks → 结论入运行记录」。证据：编排层单测。

## Task 6: 审计留痕与运行记录整合
- **Status**: `pending`
- **Priority**: medium
- **Depends On**: Task 3, Task 4, Task 5
- **Description**:
  - 整条链路（计划生成、每次 dry-run、重跑、执行、对账结论）进 `tool-calls.jsonl` 审计与运行记录。
  - before-image 位置、影响行数 N/M、written_rows、对账结论全部进运行记录字段。
- **Acceptance Criteria Addressed**: FR-9
- **Test Requirements**:
  - `rule` TR-6.1: 契约测试断言每个关键分支都命中审计记录调用（对齐 login-audit-coverage 模式）。证据：审计覆盖契约测试。

## Task 7: P3-3 文档措辞订正（ADR-020 决策五）
- **Status**: `pending`
- **Priority**: low
- **Depends On**: None
- **Description**:
  - ADR-020 决策五补一句范围说明：本期 Bearer 头承载静态 access token，OAuth 刷新轮换不在本决策范围。
- **Acceptance Criteria Addressed**: 无（文档订正）
- **Test Requirements**:
  - `rule` TR-7.1: ADR-020 决策五含范围说明句。证据：文档审阅。

## Task 8: 修复预存的 protocol test 失败
- **Status**: `pending`
- **Priority**: high
- **Depends On**: None
- **Description**:
  - `ledger-connector-protocol::tests::write_back_dry_run_never_mutates_and_keeps_the_snapshot_path` 在 2026-11-28 已确认非本次 read→extract 改名引入（stash 对比可复现）。
  - 需复现失败、定位 dry-run 路径上 snapshot_path 未被保留的根因、修复、补回归测试。
- **Acceptance Criteria Addressed**: 无（修 bug）
- **Test Requirements**:
  - `rule` TR-8.1: 该测试在 main 与 dev 上都通过；新增失败路径的回归测试。证据：cargo test -p ledger-connector-protocol 全绿。

## Task 9: 清理预存的 cargo fmt drift
- **Status**: `pending`
- **Priority**: low
- **Depends On**: None
- **Description**:
  - `ledger-agent/src/lib.rs`、`ledger-data/*`、`ledger-tools/*` 在拆分期间被反复检查但未在本次范围内 fmt。
  - 单独一次 commit 跑 `cargo fmt`，所有 drift 一次性清掉，commit message 写明 `style: cargo fmt drift cleanup`。
- **Acceptance Criteria Addressed**: 无（风格）
- **Test Requirements**:
  - `rule` TR-9.1: `cargo fmt --check` 在 workspace 全绿。证据：一行命令输出。

## Task 10: sqlite bind_scalar / bind_param doc 互相关联
- **Status**: `pending`
- **Priority**: low
- **Depends On**: None
- **Description**:
  - postgres 模块已在 doc 中互相指向（`bind_scalar` → `super::query::bind_param`，反之亦然）；sqlite 同位置还没做。
  - 纯注释级改动，不改代码。
- **Acceptance Criteria Addressed**: 无（注释）
- **Test Requirements**:
  - `rule` TR-10.1: sqlite/write_back.rs 的 `bind_scalar` doc 指向 sqlite/query.rs 的 `bind_param`，反之亦然。证据：cargo doc --no-deps 渲染对比。

## Task 11: 前端 N/M 状态机适配 8 个 BatchStrategy
- **Status**: `pending`
- **Priority**: medium
- **Depends On**: Task 2, Task 5
- **Description**:
  - 当前审批卡只追踪三数字同步（insert / update / delete），适用于所有 8 策略，但每种策略应该只显示它真正影响的数字子集（例如 `DeleteListed` 只需要 delete 数字；`InsertListed` 只需要 insert 数字）。
  - 按策略显式 N/M 块，减少用户认知负担。
- **Acceptance Criteria Addressed**: AC-2, AC-6
- **Test Requirements**:
  - `rule` TR-11.1: 8 个策略各渲染对应数字子集的 N/M 块；其余数字隐藏。证据：组件测试快照。

## Task 12: Rollback 触发流程 + UI 设计
- **Status**: `pending`
- **Priority**: medium
- **Depends On**: Task 8
- **Description**:
  - before-image snapshot 已经在 dry-run 阶段落盘（`.ledger/write-back-runs/<extraction_id>/before.parquet`），但"如何用这个 snapshot 回滚"的触发路径和用户交互未定义。
  - 需要设计：回滚按钮何时出现、回滚是独立 run 还是附加 run、回滚后的对账结论如何呈现。
- **Acceptance Criteria Addressed**: AC-7（若存在）
- **Test Requirements**:
  - `rule` TR-12.1: 回滚触发路径可被端到端测试覆盖（含 before-image 还原验证）。证据：集成测试。

## Task 13: sqlite upsert / delete 策略实现
- **Status**: `pending`
- **Priority**: low
- **Depends On**: None
- **Description**:
  - sqlite/write_back.rs 当前只实现 `UpdateListed` / `InsertListed`；其余 6 个策略返回 `InvalidRequest` stub。
  - 如果用户真的从 sqlite 目标做回写，按 postgres 同名策略实现补全；如果 sqlite 定位为只读工作区，永久 stub。
  - 决策点：需要先跟用户确认 sqlite 目标的角色。
- **Acceptance Criteria Addressed**: 无（功能扩展）
- **Test Requirements**:
  - `rule` TR-13.1: 若实现，每个补全的策略有单测覆盖；若不实现，文档写明 sqlite 不支持这些策略的理由。证据：决策 ADR 或代码注释。

## Task 14: Declarative SQL transform channel（独立 milestone）
- **Status**: `pending`
- **Priority**: low
- **Depends On**: None
- **Description**:
  - 跨 row 聚合场景（例如"按用户汇总订单总额"）当前没有通道承载。
  - 跟 write-back 无关，独立立项。
- **Acceptance Criteria Addressed**: 无（新 milestone）
- **Test Requirements**:
  - 待立项后单独定义。

## Task 15: 类型映射抽共享
- **Status**: `pending`
- **Priority**: low
- **Depends On**: None
- **Description**:
  - postgres / sqlite / snowflake 三个 encode.rs 各自维护 ADR-015 类型映射。
  - SQLite 类型集比 PG 小，无法完全共用，但"哪些类型支持"这种元数据可以集中到 ledger-core。
- **Acceptance Criteria Addressed**: 无（重构）
- **Test Requirements**:
  - `rule` TR-15.1: 三个 connector 的类型映射走同一个 ledger-core 入口；新增类型只改一处。证据：cargo doc + 代码审阅。

## Task 16: 剩余大文件物理拆分（按文件大小顺序）
- **Status**: `pending`
- **Priority**: low
- **Depends On**: None
- **Description**:
  - 候选文件（行数，截至 2026-11-28）：
    - `crates/ledger-agent/src/lib.rs`（1027，边界模糊，需设计 session）
    - `crates/ledger-query-worker/src/sql.rs`（942）
    - `crates/ledger-connector-host/src/connectors/postgres/write_back.rs`（885，内聚度高）
    - `crates/ledger-data/src/analysis/tests.rs`（884）
    - `crates/ledger-connector-host/src/server/tests.rs`（830）
    - `crates/ledger-engine/src/deps.rs`（817）
    - `crates/ledger-batch/src/lib.rs`（809）
    - `crates/ledger-data/src/extraction.rs`（753）
  - 按"先拆易、后拆难"顺序，每个文件独立 commit。
- **Acceptance Criteria Addressed**: 无（重构）
- **Test Requirements**:
  - `rule` TR-16.1: 每个拆分 commit 后 cargo check + cargo test --workspace 全绿。证据：CI 输出。

