# 回写控制面链路 - 实施计划

## Task 1: 回写工具 data.deliver（agent 会话内）
- **Status**: `completed`
- **Priority**: high
- **Depends On**: None
- **Description**:
  - 在 `ledger-tools` 新增 `data.deliver` 工具（与 `data.extract` 对称）：输入已处理批次引用 + 目标连接 ID + 目标表名 + `mode: dryRun | execute`。
  - `mode: dryRun` 时返回 `DeliverPlan` 草稿（匹配键取目标表主键、列映射按同名列）；计划不冻结，仅作审批输入。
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
  - 任何编辑触发「待重跑 dry-run」状态：旧 `DeliverPreview` 作废，「批准」按钮在重跑完成前不可用。
  - 预检结果为常驻结果块（N==M 绿色、N!=M 红色阻断、待重跑灰色）。
  - 数据面已就绪：`ledger-workspace::deliver::{dry_run, execute_with_second_gate, reconcile_target_row_count}` 全部可用；`DeliverRecord` 已挂到 `RunRecord.deliver`。前端只需编排调用 + 渲染。
- **Acceptance Criteria Addressed**: AC-2, AC-6
- **Test Requirements**:
  - `rule` TR-2.1: 状态机覆盖「展示 N → 编辑 → 待重跑（批准禁用）→ 重跑出新 N → 可批准」。证据：前端审批卡组件测试。
  - `rubric` TR-2.2: 结果块常驻性与颜色区分；scale 1-5，锚点 1=toast 一闪、3=卡内可见但关卡丢失、5=常驻且颜色显式；阈值 >=4。证据：组件测试 + 手工验证截图。

## Task 3: 第一道闸门——dry-run 预检编排
- **Status**: `done`
- **Priority**: high
- **Depends On**: Task 1
- **Description**:
  - 控制面（ledger-app 或 ledger-tools 编排层）新增 dry-run 编排：批准计划后构造 `DeliverRequest{ mode: DryRun, activity_kind: Deliver }`，经 `ConnectorClient` 下发，拿到 `DeliverPreview{ affected_rows, before_image_path, taken_at }`。
  - `activity_kind` 判定唯一来源 = 任务携带 `Some(deliver_plan)`（FR-6）。
  - 预览结果持久化为审批快照的一部分。
  - **落地决策（2026-11-27 用户拍板）**：dry-run 不产生 RunRecord；approved preview + 冻结 plan + source 批次持久化为 `.ledger/deliver-pending/<call-id>.json` 的 `DeliverPending` 快照，执行时再并入 `RunRecord.deliver`。
- **Acceptance Criteria Addressed**: AC-3, AC-4
- **Test Requirements**:
  - `rule` TR-3.1: 编排层单测覆盖「携带 deliver_plan 的 run 下发 activity_kind=Deliver」「不携带的 run 无法构造 deliver pass」。证据：编排层单测（`dry_run_maps_response_into_preview_and_stamps_apply` + `non_apply_stamp_is_rejected_before_sending`）。
  - `rule` TR-3.2: dry-run 响应正确映射为 `DeliverPreview` 并持久化。证据：单测（`pending_snapshot_survives_save_read_delete_round_trip`）。

## Task 4: 第二道闸门——执行前重跑 N/M 比对
- **Status**: `done`
- **Priority**: high
- **Depends On**: Task 2, Task 3
- **Description**:
  - 用户批准预检后点「执行」时，控制面自动重跑一次 dry-run 拿 M；M==N 放行执行，M!=N 阻断并提示行数漂移。
  - 审批快照计划与执行下发计划逐字节一致（执行时不再重查、不接受编辑）。
  - 放行后下发 `mode: Execute, activity_kind: Deliver`，拿到 `written_rows`。
  - **落地位置**：`ledger-agent-tools/src/tools/business/orchestration/deliver.rs` execute 分支调 `execute_with_second_gate`，Blocked/Executed 两路径分支处理；plan 来自 pending 快照（非重建）。
- **Acceptance Criteria Addressed**: AC-3
- **Test Requirements**:
  - `rule` TR-4.1: 编排层单测覆盖「N==M 放行执行」「N!=M 阻断」两条路径。证据：编排层单测。
  - `rule` TR-4.2: 执行下发的计划与审批快照逐字节一致（序列化比对）。证据：单测。

## Task 5: 执行后对账接线（ADR-009 checks）
- **Status**: `done`
- **Priority**: medium
- **Depends On**: Task 4
- **Description**:
  - 真执行完成后自动对账：`reconcile_target_row_count` 重读目标表行数与 written_rows 比对，结论写进 `DeliverRecord.reconciliation`（`DeliverReconciliation{target_table, expected, actual, matched}`）。
  - 对账失败不把成功写回降级为工具错误——写回已发生，结论 beside-the-record 呈现（`eprintln!` + record 内 `matched:false`）。
  - 复用既有 connector client 走同一传输与凭证；不是 ADR-009 checks（那个不能触达外部连接）。
- **Acceptance Criteria Addressed**: AC-5
- **Test Requirements**:
  - `rule` TR-5.1: 编排层单测覆盖「执行成功 → 触发 checks → 结论入运行记录」。证据：编排层单测。

## Task 6: 审计留痕与运行记录整合
- **Status**: `done`（既有通道覆盖）
- **Priority**: medium
- **Depends On**: Task 3, Task 4, Task 5
- **Description**:
  - 整条链路（计划生成、每次 dry-run、重跑、执行、对账结论）经 `data.deliver` tool 调用自动进 `tool-calls.jsonl` 审计，复用 ADR-006/ADR-007 通道，不另起通道。
  - before-image 位置（pending snapshot 内）、影响行数 N（approved_preview）/M（rerun_preview）、written_rows、对账结论（reconciliation）全部进 `DeliverRecord` 落盘到 `.ledger/deliver-runs/<extraction_id>/run.json`。
- **Acceptance Criteria Addressed**: FR-9
- **Test Requirements**:
  - `rule` TR-6.1: 契约测试断言每个关键分支都命中审计记录调用（对齐 login-audit-coverage 模式）。证据：审计覆盖契约测试。

## Task 7: P3-3 文档措辞订正（ADR-020 决策五）
- **Status**: `completed`（范围说明句已于 2026-11-27 复核时补入 ADR-020 决策五）
- **Priority**: low
- **Depends On**: None
- **Description**:
  - ADR-020 决策五补一句范围说明：本期 Bearer 头承载静态 access token，OAuth 刷新轮换不在本决策范围。
- **Acceptance Criteria Addressed**: 无（文档订正）
- **Test Requirements**:
  - `rule` TR-7.1: ADR-020 决策五含范围说明句。证据：ADR-020 第 73 行「范围说明（2026-11-27 复核补充）：本期 Bearer 头承载静态 access token，OAuth 刷新轮换（refresh token → 新 access token）不在本决策范围」。

