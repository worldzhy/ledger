# 030 系统层命令名定稿：Deliver 取代 Apply 作为通用执行单位

- 状态：已采纳（2026-11-30）
- 日期：2026-11-30
- **supersedes：ADR-028 的命名节**（ADR-028 第 129 行"系统层 = Apply"、第 149-162 行"WriteBack* → Apply* 改名表"被本 ADR 推翻）
- **修订（2026-12-01）**：本文 L35 改名表"apply_run 表 → deliver_run 表"已过时——`analysis_run` + `deliver_run` 两表合并为 `task_run` 单表（ADR-029 2026-12-01 修订）。表名对照以 ADR-029 现行表清单为准。
- 相关：ADR-028（任务单向性、Analysis/Apply 分层模型）、ADR-019（回写计划与两道闸门）、ADR-029（SQLite 元数据存储）
- 依据：2026-11-30 用户拍板（评审 round9 决策点 1）

## 背景

ADR-028（2026-11-29）定稿"系统层写回客户库的通用执行单位统一命名为 Apply"，并列出 `WriteBack* → Apply*` 全量改名表。

2026-11-30 阶段 1 落地时（commit 6b48197、0e50125），实际改名为 `Deliver*`——与 ADR-028 命名节不一致。代码已全绿、测试已通过。

## 决策

**Deliver 是唯一命名，Apply 彻底作废。**

- `Apply` 完全作废——既不作为系统层命令/类型/tool 名，也不再作为业务层术语。
- `Deliver` 是系统层 wire 命令、plan、outcome、tool、模块名、业务活动名的唯一命名。

### 命名对照表（取代 ADR-028 第 149-162 行）

| 旧（ADR-028 写错） | 新（本 ADR 定稿） |
| --- | --- |
| `Request::Apply` | `Request::Deliver` |
| `ApplyRequest` / `ApplyResponse`（protocol） | `DeliverRequest` / `DeliverResponse` |
| `ApplyPlan` / `ApplyOutcome` / `ApplyMode` | `DeliverPlan` / `DeliverOutcome` / `DeliverMode` |
| `Connector::apply()` | `Connector::deliver()` |
| `data.apply` tool / `DataApplyTool` | `data.deliver` tool / `DataDeliverTool` |
| 类型/模块路径 `apply.rs` | `deliver.rs` |
| `RunRecord.apply` | `RunRecord.deliver` |
| `TaskAnalysisSpec.apply_plan` | `TaskAnalysisSpec.deliver_plan` |
| `PreparedCall.apply_plan` | `PreparedCall.deliver_plan` |
| `apply_run` 表 | `deliver_run` 表 |

### 保持不变

- 业务标签 `write_back`（task 模板预填名）
- `WriteStrategy`（已改名完毕，不再改动）

## 为什么不是 Apply

1. **语义精确性**：`Deliver` = "交付到客户系统"，与"把数据写回客户库"的业务动作精确对应；`Apply` 是泛化动词，会与"应用配置 / 应用策略"等语义混淆。
2. **单一命名**：`Deliver` 既是系统层命令名，也是业务活动名——避免「Apply 既是业务活动又是系统命令」的同名歧义，干脆统一到 `Deliver` 一个词。
3. **与 restore 业务标签对偶**：`Deliver`（写回）与「restore」（还原）在业务语义上对偶清晰。但 **restore 不是系统层命令**——它是业务层预填标签（见 ADR-028 术语表），恢复 = 一次 Deliver，输入产物换成 backup blob，系统层不为此新增命令。

## 跨宿主检验

- wire 协议 `Request::Deliver` 与 `Request::Deliver` 在 wire 上序列化为 `"deliver"`（serde camelCase 自动处理），与 `"apply"` 不同——这是**破坏性 wire 变更**。
- 系统未上线，无外部消费方，破坏性变更可接受。
- `ActivityKind::Deliver` 与 `ActivityKind::Analysis` 构成 fail-closed 判定的两个盖章值（ADR-028 已定），本 ADR 不变。

## 影响

- ADR-028 命名节作废（第 129 行"系统层 = Apply"、第 149-162 行改名表）。
- ADR-019 决策二 `BatchStrategy`、决策三 "按 run 类型放开写" 同时被 ADR-028 + 本 ADR 取代（前者已改 `WriteStrategy`，后者已废 `RunKind` 改 `ActivityKind`）。
- ADR-029 的 `apply_run` 表名应订正为 `deliver_run`（本 ADR 头部标注修订）。
- specs/deliver-control-plane/spec.md 与 tasks.md 正文已按本 ADR 命名表整体订正（2026-11-30，commit 455b271）；spec 目录同步由 `write-back-control-plane` 改名为 `deliver-control-plane`。
- 前端命名（ledger-website 仓）下一轮同步。

## 不变量

- 代码层（commit 0e50125）即为契约真源；本 ADR 是文档对齐，不是代码变更。
- 后续任何新增 wire 命令、tool、模块，禁止再引入 `Apply*` 命名——一律用 `Deliver*`。restore 作为业务层预填标签，不产生独立系统命令/tool/模块名（恢复 = 一次 Deliver，输入为 backup blob）。
