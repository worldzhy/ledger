# 回写控制面链路（两道闸门）- 规格

> **Status（2026-11-30）**：本文使用旧命名（`WriteBack*` / `RunKind` / `run_kind` / `data.write_back`）。当前代码已全改 `Deliver*` / `ActivityKind` / `activity_kind` / `data.deliver`（ADR-030）。两道闸门机制本身仍然有效；命名映射以 [ADR-030](../../decisions/030-deliver-as-system-command-name.md) 为准，正文下一轮契约同步时整体订正。

## Overview

- **Summary**: 把 ADR-019 决策四的回写执行链路从「connector-host 可执行 dry-run/execute」打通到控制面：agent 会话内生成回写计划草稿 → 审批卡受约束编辑（纠正 agent 的 schema 映射错误）→ 两道闸门（dry-run 预检 + 执行前重跑 N/M 比对）→ 真执行 → 执行后对账接线。
- **Purpose**: 当前回写链路只有最底层 wire 能力（dry-run/execute、RunKind 戳记、before-image），控制面无任何调用方。回写型任务目前是半成品，无法被用户实际使用。本规格兑现 ADR-019 决策三、决策四的全部承诺。
- **Target Users**: ledger 桌面端用户（外包业务数据处理后回写客户生产库的场景）。

## Goals

- agent 在会话中可生成 `WriteBackPlan` 草稿，计划冻结为任务快照（`TaskAnalysisSpec.write_back_plan`）。
- 审批卡展示计划 + 影响行数 + before-image 摘要；匹配键/列映射可受约束编辑（下拉选自目标表 discover 结果），编辑即作废旧影响行数、强制重跑 dry-run。
- 两道闸门：执行前自动重跑 dry-run，N≠M 阻断，N==M 放行；审批快照与执行下发的计划逐字节一致。
- `RunKind::WriteBack` 戳记的下发判定 = `TaskAnalysisSpec.write_back_plan.is_some()`，唯一来源，fail-closed。
- 真执行后接线 ADR-009 checks（行数守恒），结果进运行记录。

## Non-Goals

- 不做「新建任务」表单的回写计划编辑区（回写计划由 agent 会话内生成，任务表单留到后续）。
- 不做产物导出降级路径（连接器不可达时的 SQL 文件渲染，ADR-019 决策一的 D 语义，本期不做）。
- 不做双向对账同步（ADR-019 已排除的 C 语义）。
- 不改数据处理逻辑本身（匹配键/列映射的「受约束编辑」仅纠正 agent 的 schema 映射错误，不是让用户重新设计业务逻辑）。
- 不做 MCP OAuth 刷新轮换（P3-3 文档措辞订正除外）。

## Background & Context

- **已落地（定论，代码证据）**：
  - `WriteBackPlan` 方言无关（`types.rs#L391`）；`TaskAnalysisSpec.write_back_plan: Option<WriteBackPlan>`（决策一补）。
  - `RunKind::{Analysis, WriteBack}` 戳记（`types.rs#L360`），`WriteBackRequest.run_kind` 必填无 default（`protocol.rs#L95`），dispatch 层 fail-closed（`dispatch.rs#L88`）。
  - PostgreSQL/SQLite before-image 真实写出（`postgres.rs#L337 snapshot_pg_rows`、`sqlite.rs`）。
  - `data.call` 动作型工具审批接线（`tools/data/call.rs`）。
- **缺口（本轮要补）**：
  - 控制面（ledger-tools / ledger-data / src-tauri）无任何 `write_back` 调用方。
  - 无回写计划生成工具（agent 无法产出 `WriteBackPlan`）。
  - 无审批卡常驻预检结果块，无 N/M 比对编排，无执行前重跑。
  - 无执行后对账接线。
- **前序评审**：[2026-11-27-adr-019-020-expert-review-round-2.md](../../reviews/2026-11-27-adr-019-020-expert-review-round-2.md)。

## Functional Requirements

- **FR-1（计划生成）**: agent 通过 `data.write_back` 工具（`mode: dryRun`）生成 `WriteBackPlan` 草稿；输入为已处理批次引用 + 目标连接 + 目标表，输出计划草稿（含匹配键、列映射）。计划不冻结，仅作为审批输入。`data.write_back` 与 `data.extract` 对称：extract 拉外部数据进工作区，write_back 推工作区批次回外部。
- **FR-2（计划冻结）**: 用户在审批卡批准计划草稿后，计划冻结为任务快照 `TaskAnalysisSpec.write_back_plan`（`Some`）；此后执行一律以快照为准，执行时不再重查、不再接受编辑。
- **FR-3（受约束编辑）**: 审批卡上匹配键/列映射的可选项来自对目标表的 discover 结果（真实列名下拉）；目标表名同样走连接校验。编辑后旧 `WriteBackPreview`（影响行数）立即作废，审批卡显示「待重跑 dry-run」，必须重跑后才能再次批准。
- **FR-4（第一道闸门：dry-run 预检）**: 批准计划后，控制面向 connector-host 下发 `WriteBackRequest{ mode: DryRun, run_kind: WriteBack }`，拿到 `WriteBackPreview{ affected_rows, before_image_path, taken_at }`，常驻呈现在审批卡（禁止瞬时 toast）。
- **FR-5（第二道闸门：执行前重跑 N/M 比对）**: 用户批准预检结果后、真执行前，控制面自动重跑一次 dry-run 拿到 M；M == N 放行执行，M != N 阻断执行并提示「影响行数从 N 变为 M，请重新确认」。审批快照与执行下发计划逐字节一致。
- **FR-6（RunKind 下发判定）**: `WriteBackRequest.run_kind` 的唯一生产来源是「当前执行的任务携带 `Some(write_back_plan)`」；不带回写计划的 run 一律 `Analysis`，任何 write_back pass 不得以其他途径盖戳。
- **FR-7（真执行）**: N==M 放行后，控制面下发 `mode: Execute, run_kind: WriteBack`，拿到 `written_rows`；结果（影响行数、写入行数、before-image 位置）进运行记录。
- **FR-8（执行后对账）**: 真执行完成后自动跑 ADR-009 项目级 checks（行数守恒等），对账结论进运行记录。
- **FR-9（审计留痕）**: 整条链路（计划生成、每次 dry-run、每次重跑、执行、对账）进 `tool-calls.jsonl` 审计与运行记录，复用 ADR-006/ADR-007，不另起通道。

## Non-Functional Requirements

- **NFR-1**: 关键路径（回写链路）改动必须同 PR 新增/更新行为级测试（契约测试覆盖 run_kind 下发判定、N/M 阻断、编辑作废旧预览）。
- **NFR-2**: 审批卡预检结果为页面内常驻结果块，直到下一次同类操作或离开页面才清空（结果类提示禁止瞬时 toast）。
- **NFR-3**: 错误词汇使用 `ErrorCode` 枚举，不新增自造字符串码。

## Constraints

- **Technical**: 不新增进程、不新增常驻服务（ADR-000、ADR-019 跨宿主检验）；connector-host 仍是唯一连接器进程；wire protocol 形状已稳定（`PROTOCOL_VERSION` pinned to 1），本期不改 wire。
- **Business**: 系统未上线，`.ledger` 目录结构可直接重建，无数据迁移包袱。
- **Dependencies**: connector-host dry-run/execute、RunKind fail-closed、before-image 已就绪；审批卡片机制（`PreparedCall`/`PolicyScope`）已就绪。

## Assumptions

- 本期只支持 `Update` 语义（ADR-019 决策二：先做 A 修复回写）；`Insert`（B 增量分发）的 before-image 语义（批次级删除回滚）本期不实现，计划工具对 `Insert` 暂返回不支持。
- 回写计划草稿的「目标表 discover」复用现有 `data.discover` 能力，不新探 schema。

## Acceptance Criteria

### AC-1: agent 可生成回写计划草稿
- **Type**: `rule`
- **Given**: 一个已完成的处理批次（Parquet 结果）
- **When**: agent 调用计划生成工具，传入批次引用 + 目标连接 + 目标表
- **Then**: 返回一份 `WriteBackPlan` 草稿（含匹配键、列映射占位），且该草稿尚未冻结
- **Pass Condition**: 工具返回结构可被审批卡消费；契约测试覆盖「缺目标表时拒绝」
- **Evidence**: ledger-tools 新工具模块单测 + wire 形状金线测试

### AC-2: 审批卡受约束编辑作废旧预览
- **Type**: `rule`
- **Given**: 一份已展示 dry-run 影响行数 N 的回写计划审批卡
- **When**: 用户在审批卡上修改匹配键或列映射（下拉选自目标表真实列）
- **Then**: 旧 N 立即标记作废，卡面显示「待重跑 dry-run」，在重跑完成前「批准」按钮不可用
- **Pass Condition**: 前端常驻结果块状态机测试覆盖「编辑 → 待重跑 → 重跑 → 可批准」
- **Evidence**: 前端审批卡组件测试 + 控制面编排单测

### AC-3: 执行前重跑 N/M 比对阻断
- **Type**: `rule`
- **Given**: 用户已批准影响行数 N 的预检结果
- **When**: 真执行前自动重跑 dry-run 得到 M
- **Then**: M != N 时阻断执行并提示行数漂移；M == N 时放行
- **Pass Condition**: 编排层单测覆盖「N==M 放行」「N!=M 阻断」两条路径
- **Evidence**: ledger-app / ledger-tools 编排层单测

### AC-4: RunKind 戳记唯一来源
- **Type**: `rule`
- **Given**: 任意一次 write_back pass
- **When**: 控制面构造 `WriteBackRequest`
- **Then**: `run_kind` 为 `WriteBack` 当且仅当任务携带 `Some(write_back_plan)`；否则请求不存在（analysis run 不可能产生 write_back pass）
- **Pass Condition**: 契约测试断言「无 write_back_plan 的 run 无法构造出 run_kind=WriteBack 的请求」
- **Evidence**: 编排层单测 + dispatch fail-closed 既有测试

### AC-5: 执行后对账接线
- **Type**: `rule`
- **Given**: 一次成功的回写执行
- **When**: 执行完成
- **Then**: 自动触发 ADR-009 项目级 checks，对账结论（行数守恒等）写入运行记录
- **Pass Condition**: 编排层单测覆盖「执行成功 → 触发 checks → 结论入记录」
- **Evidence**: ledger-app 编排层单测

### AC-6: 审批卡常驻预检结果块
- **Type**: `rubric`
- **Dimension**: 结果类提示的可见性与持久性
- **Scale**: 1-5
- **Anchors**: 1 = 用瞬时 toast 呈现预检结果，一闪而过；3 = 结果在审批卡内可见但关闭卡片后丢失；5 = 结果块常驻审批卡，直到下一次同类操作或离开页面才清空，且 N/M 状态用颜色显式区分
- **Pass Threshold**: >= 4
- **Evidence**: 前端审批卡组件实现 + 手工验证

## Open Questions

- [x] 回写工具已定为 `data.write_back`（与 `data.extract` 对称），mode 作为输入参数（dryRun / execute），不再单独设 plan 工具。
- [ ] 执行前重跑 dry-run 的时机：是用户点「执行」按钮时立即重跑，还是审批通过后由后台自动重跑？（倾向用户点「执行」时重跑，避免审批通过与执行之间又隔一段时间——待实现时定）
