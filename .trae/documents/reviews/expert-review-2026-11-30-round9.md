# 专家评审 round 9 · ADR-028 阶段 2 全局梳理

- 日期：2026-11-30
- Scope：`workspace`（单仓 Rust 应用，非 devbie/newbie 体系；复用 §1/§4/§5/§7/§8 方法层）
- 触发：用户"总揽全局，梳理执行计划，整理各类相关文档"

## 1. 锚点

| 字段 | 值 |
|------|---|
| branch | `dev`（非 main） |
| HEAD | `0e50125` |
| 工作树 | 0 dirty |
| 并行会话 | 无 |

## 2. 范围与方法

- 取证命令：`git branch --show-current / git rev-parse --short HEAD / git status --porcelain`；Grep 全仓扫描 `WriteBack|write_back|write-back|Apply*|data.apply|data.write_back|run_kind|Rollback|is_rollback|rolls_back_run_id|finalize_rollback|read_last_record|BatchStrategy|apply_run`
- 边界：只读评审，不改代码、不动 backlog

## 3. 结论摘要

ADR-028 阶段 1（Apply→Deliver 改名）已干净落地（HEAD 0e50125），但**文档层与代码层存在大规模命名漂移**：specs/、ADR-019、ADR-029 仍用旧命名（`WriteBack*` / `BatchStrategy` / `RunKind` / `run_kind`），与代码现状（`Deliver*` / `WriteStrategy` / `ActivityKind` / `activity_kind`）脱节。"阶段 2"无文档定义。

维度评分（1-5）：代码-文档一致性 2 / 执行计划清晰度 2 / ADR 取代链 3 / 测试覆盖 4 / 命名宪法执行 3。

## 4. P0

无。

## 5. P1

- **R9-P1-01**：[specs/spec.md](file:///Users/worldzhy/src/ledger/.trae/documents/specs/write-back-control-plane/spec.md) 全文旧命名（40 处 `WriteBack*` / `RunKind` / `run_kind`）。
- **R9-P1-02**：[specs/tasks.md](file:///Users/worldzhy/src/ledger/.trae/documents/specs/write-back-control-plane/tasks.md) 全文旧命名 + 状态失真（31 处）。
- **R9-P1-03**：[ADR-019](file:///Users/worldzhy/src/ledger/.trae/documents/decisions/019-write-back-plan.md) 决策二 `BatchStrategy`、决策三 "按 run 类型放开写" 与 ADR-028 冲突，但 ADR-028 未在头部标注 supersedes ADR-019 部分决策。
- **R9-P1-04**：[backlog.md 第 5 条](file:///Users/worldzhy/src/ledger/.trae/documents/backlog.md) "回滚触发流程" 概念已被 ADR-028 推翻为 "restore task 独立类型"，但 backlog 未更新概念模型。

## 6. P2

- **R9-P2-01**：[ADR-029](file:///Users/worldzhy/src/ledger/.trae/documents/decisions/029-sqlite-metadata-store.md) 用旧命名 `apply_run` / `Apply`（4 处）。ADR-029 晚于 ADR-028 定稿（2026-11-29），是活文档写错。
- **R9-P2-02**：[ADR-028](file:///Users/worldzhy/src/ledger/.trae/documents/decisions/028-task-directionality.md) 自身存在术语并存：第 129 行说 "系统层 = Apply"，第 149-162 行说 "WriteBack* → Apply*"，但代码已全改 `Deliver*`。

## 7. 误报剔除

- `parquet-catalog/paths.rs` 的 `apply_pending_root/file` 是磁盘布局路径名（`.ledger/apply-pending/`），不属于 wire/类型改名范围，保持原样正确。

## 8. 已核验通过的不变量

- 代码层 grep：全仓 `*.rs` 无 `WriteBack*` / `run_kind` / `Rollback` / `is_rollback` / `finalize_rollback` / `read_last_record` 残留
- `cargo check --workspace --all-targets` + `cargo test --workspace` 全绿（HEAD 0e50125）
- `ActivityKind::Deliver`、`DeliverPlan`、`DeliverRequest/Response`、`deliver_run` 表、`data.deliver` tool 全部落位

## 9. 覆盖率清单

| 域 | 审了 | 没审 |
|----|------|------|
| 文档命名漂移 | decisions/（30 ADR）、specs/（2）、backlog、designs/（11） | reviews/（历史快照，按宪法不改） |
| 代码命名残留 | 全仓 `*.rs` 旧命名 | 前端代码（ledger-website 仓，不在工作区） |
| 执行计划 | specs/tasks.md、backlog、ADR-028 | 前端实施计划、里程碑排期文档（不存在） |

## 10. 决策点与用户拍板（2026-11-30）

**决策点 1**（Apply vs Deliver 哪个是系统层真名）→ 用户拍板 **A：代码对，Deliver 是真名**。
**决策点 2**（阶段 2 范围）→ 用户拍板 **A：文档对齐先行**。

## 11. 修复路线（用户拍板后）

1. 新 ADR-030：系统层命令名定稿为 Deliver，supersedes ADR-028 命名节
2. ADR-028 / ADR-019 / ADR-029 头部加 superseded-by / 修订注（正文不改）
3. specs/spec.md + tasks.md 加 Status: superseded-by 横幅（正文不动，按"living 文档契约变更必须在同一 PR 同步更新"宪法，下一轮再正文同步）
4. backlog 第 5 条改写
