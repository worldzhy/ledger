# Expert Review — Backlog 第 2 条「四项预算（暂缓）」

- 日期：2026-11-28
- Scope：`plan`（backlog.md 第 2 条主张评审）
- 评审模式：只读，不改代码、不动 backlog
- 评审开始：2026-11-28 03:07 CST；结束：2026-11-28 03:25 CST

## 1. 锚点

| 字段 | 值 |
| --- | --- |
| 仓库 | `/Users/worldzhy/src/ledger` |
| 分支 | `dev`（非 main，通过） |
| HEAD | `edf9017` |
| 工作树 | 干净（`git status --porcelain` 无输出） |
| 并行会话 | 无在途改动，结论非 provisional |

命令出处：`git rev-parse --abbrev-ref HEAD && git rev-parse --short HEAD && git status --porcelain`。

## 2. 范围与方法

被审对象：[backlog.md 第 2 条](file:///Users/worldzhy/src/ledger/.trae/documents/backlog.md#L10-L14)「四项预算（暂缓）」全文。

主张拆解与依赖路径映射：

| 主张 | 内容 | 依赖取证路径 |
| --- | --- | --- |
| C1 | ADR-004 要求单次运行时长、命令数、磁盘写入量、网络请求数四项上限 | [ADR-004](file:///Users/worldzhy/src/ledger/.trae/documents/decisions/004-autonomy-and-approval.md#L32-L34) 「预算」节 |
| C2 | 当前只保留容器内存/CPU/时长兜底 | `crates/ledger-core/src/types.rs` `ResourceLimits`；`crates/ledger-engine/src/execute.rs` `--memory`/`--cpus`/timeout |
| C3 | 启用条件：出现真实失控迹象或进入外测 | backlog 第 2 条原文 |
| C4 | 启用时按分层归属实现：内存/CPU/时长由容器强制 | `execute.rs` 已装配 `--memory`/`--cpus`/hard timeout |
| C5 | 命令数由镜像内包装器计数 | 当前代码状态核查（grep `command_count` 等） |
| C6 | 磁盘写入按运行目录增量轮询 | 当前代码状态核查 |
| C7 | 网络请求由 ADR-007 工具层计数 | [ADR-007](file:///Users/worldzhy/src/ledger/.trae/documents/decisions/007-external-tools-and-approval.md) 与当前代码核查 |
| C8 | 预算值放项目策略文件 | `crates/ledger-core/src/settings.rs` `ProjectPolicy` |

明确排除：镜像内包装器实现细节、外测验收方式、失控迹象的具体阈值——这些属于启用后的实现设计，不在本轮主张评审范围。

取证方法：全仓 grep（`budget`/`command_count`/`write_bytes`/`network_requests`/`--memory`/`--cpus`/`time_limit_seconds`/`ResourceLimits::default`/`ProjectPolicy`），逐处 Read 确认接线；无并行子代理（plan scope 主张数少，主会话直接复核即可）。

## 3. 结论摘要

backlog 第 2 条整体**成立**，是对 ADR-004 预算节当前落地状态的准确快照，且「暂缓」的启用条件写法与代码现状自洽。但存在 2 条证据缺口与 1 条措辞精度问题，需在 backlog 条目中补正（不影响「暂缓」决定本身）。

维度评分：

| 维度 | 评分（/5） | 说明 |
| --- | --- | --- |
| 架构分层 | 4 | 四项预算的归属拆分（容器/包装器/轮询/工具层）方向正确，无越层 |
| 契约一致性 | 3 | 现状快照基本准确，但「只保留容器内存/CPU/时长兜底」漏了 agent 步级上限 |
| 可验证性 | 3 | 启用条件写了「真实失控迹象」但未定义判定信号，启用时会模糊 |
| 文档与代码同步 | 4 | ADR-004「超出预算暂停并等待确认」的契约在当前代码无对应实现，backlog 未标注此偏差 |

## 4. 主张判定表

| 主张 | 判定 | 依据 |
| --- | --- | --- |
| C1 | 成立 | ADR-004「预算」节（004-autonomy-and-approval.md L32-L34）明确列四项：单次运行时长、命令数、磁盘写入量、网络请求数。 |
| C2 | 成立（有缺口，见 F1） | `ResourceLimits`（types.rs L107-L121）含 `memory_bytes`/`cpu_count`/`time_limit_seconds` 三字段；`execute.rs` L119-L122 将 `--memory`/`--cpus` 传入容器，L152 将 `time_limit_seconds` 转为 hard timeout。命令数/磁盘写入量/网络请求数三项无运行时计数（grep `command_count`/`write_bytes`/`network_requests` 零命中）。 |
| C3 | 成立 | backlog 原文即启用条件，与「暂缓」状态自洽。 |
| C4 | 成立 | 容器兜底已 live 装配：`execute.rs` L119-L122 `--memory`/`--cpus`；L152 `Duration::from_secs(request.limits.time_limit_seconds.max(1))`。 |
| C5 | 成立（当前未实现，属计划） | grep `command_count`/`tool_call_count`/`call_count` 全仓零命中；backlog 明确标注「启用时」，属计划项非现状声明。 |
| C6 | 成立（当前未实现，属计划） | 无运行目录增量轮询代码；同上属计划项。 |
| C7 | 成立（有缺口，见 F2） | ADR-007 L57「调用计入 ADR-004 的网络请求数与字节数预算」为契约；但当前代码 grep `budget` 在工具层零命中（仅 `token_budget` 属上下文预算，非网络预算），说明 ADR-007 的计数契约在代码侧尚未落地。 |
| C8 | 不成立（见 F3） | `ProjectPolicy`（settings.rs L138-L153）当前字段为 `version`/`grants`/`connection_grants`/`context`，**无预算字段**；而 `ResourceLimits` 经 `AppConfig.limits`（src-tauri/src/lib.rs L47）从应用全局配置注入，非项目策略文件。backlog 称「预算值放项目策略文件」与当前接线不符。 |

## 5. 方案外新发现

### F1（P2）「只保留容器内存/CPU/时长兜底」措辞漏了 agent 步级上限

backlog 第 2 条称「当前只保留容器内存/CPU/时长兜底」。实际代码中还存在一个**非容器**的兜底：`AgentRuntime.max_steps = 12`（[agent.rs L133](file:///Users/worldzhy/src/ledger/src-tauri/src/agent.rs#L133)），超限返回「已达到本轮 12 步上限」（[lib.rs L379-L383](file:///Users/worldzhy/src/ledger/crates/ledger-agent/src/lib.rs#L379-L383)）。

该上限针对**模型工具调用轮次**，不对应 ADR-004 的「命令数」（它计的是 agent turn 步数，不是镜像内执行的 shell 命令数），方向不同但确实是另一道失控刹车。backlog 的「只保留」表述会让读者误以为除容器三项外无任何计数兜底。

建议（待用户拍板）：在 backlog 第 2 条补一句「另存在 agent 步级上限 max_steps=12（计工具调用轮次，非命令数）」，或在 F3 的修订中一并澄清。

### F2（P2）ADR-004「超出预算暂停并等待确认」契约当前无对应实现

ADR-004 决策表 L26「超出预算 → 暂停并等待确认」，但当前：
- 容器超时（`execute.rs` L152）只返回 `timed_out` 标记并结束 run（[execute.rs L157](file:///Users/worldzhy/src/ledger/crates/ledger-engine/src/execute.rs#L157)），**没有「暂停并等待确认」的交互路径**；
- 命令数/磁盘/网络三项预算本身未实现，自然无超限处理。

这不是 backlog 第 2 条的错误——backlog 正确地把这些标为「启用时」才做——但 backlog 未在任何位置标注「ADR-004 决策表的『超出预算暂停并等待确认』一行同样暂缓」。读者对照 ADR-004 时可能误以为该行已实现。

建议：在 backlog 第 2 条显式标注「ADR-004 决策表中『超出预算→暂停并等待确认』一行随四项预算一并暂缓」。

### F3（P2，主 finding）「预算值放项目策略文件」与当前接线不符

backlog 与 ADR-004 两处的说法：
- ADR-004 L34：「预算放在项目配置中，不写成产品常量」；
- backlog 第 2 条 L14：「预算值放项目策略文件」。

当前代码实际接线：
- `ResourceLimits`（types.rs L107）是纯 Rust 结构体，**无 serde default 之外的项目级读取**；
- live 路径 `runtime.rs` L72 `limits: config_snapshot.limits`，来源是 `AppConfig.limits`（[lib.rs L47](file:///Users/worldzhy/src/ledger/src-tauri/src/lib.rs#L47)）——这是 **Tauri 应用全局配置**，不是项目工作区下的 `.ledger/` 策略文件；
- `ProjectPolicy`（settings.rs L138-L153）字段仅 `version`/`grants`/`connection_grants`/`context`，无预算字段；项目策略的加载路径是 `policy.rs` L17 `load(workspace)`，与 `ResourceLimits` 无交集；
- 其他调用点 `ledger-app/src/run.rs` L178、`ledger-data/src/graph.rs` L316、`ledger-tools/src/tools/task.rs` L243 全部硬编码 `ResourceLimits::default()`（2 GiB / 2 核 / 300 秒）。

判定：backlog 的「预算值放项目策略文件」是**启用时的目标设计**，非现状声明，但它没有与 ADR-004 L34 的「项目配置」对齐口径——「项目策略文件」（`.ledger/` 下，按 workspace 加载）与「项目配置」（当前实现为应用全局配置）是两个不同落点。启用时需拍板：预算到底进 `ProjectPolicy`（per-workspace）还是进 `AppConfig`（per-app）。这不是代码 bug，是 backlog 条目把「目标落点」写死成「项目策略文件」但未说明当前差距，启用时会产生返工。

**裁决（2026-11-28 用户拍板）**：预算全局落点，进 `AppConfig`，不进 `ProjectPolicy`。已落 [ADR-021](file:///Users/worldzhy/src/ledger/.trae/documents/decisions/021-budget-global-placement.md) 取代 ADR-004「预算」节落点条款；backlog 第 2 条已同步修订（含 F1/F2 附注）。F3 关闭。

## 6. 已核验通过的不变量

- 容器内存/CPU/时长兜底确为 live 装配（非仅测试代码）：`execute.rs` 是生产执行路径，`--memory`/`--cpus`/timeout 均在 `run` 的 args 列表中（L119-L122、L152）。
- 命令数/磁盘写入/网络请求三项预算确无运行时计数实现：全仓 grep 三个关键词零命中，不存在「声称已加固但实际未做」的代码点。
- `ProjectPolicy` 确无预算字段：settings.rs L138-L153 全字段枚举已确认。
- max_steps=12 确为 agent 轮次上限而非命令数：lib.rs L379 计数变量是 `steps`（turn 循环），每次循环对应一次模型工具调用，不对应容器内 shell 命令数。

## 7. 覆盖率清单

审了：
- ADR-004 预算节与决策表；
- ADR-007 字节/网络计数契约；
- `ResourceLimits` 定义、default、全部 5 处构造点；
- `execute.rs` 容器 args 装配；
- `ProjectPolicy` 字段与加载路径；
- agent 步级上限实现；
- backlog 第 2 条全文。

没审：
- 镜像内包装器（wrapper）的实现可行性（属启用阶段）；
- 运行目录增量轮询的性能影响评估；
- 外测网络口径（backlog 第 1 条，不在本轮）；
- 失控迹象的阈值定义。

## 8. 修复优先级

| 优先级 | 项 | 动作 |
| --- | --- | --- |
| 1 | F3 | backlog 第 2 条「预算值放项目策略文件」澄清为目标设计，并标注当前 `ResourceLimits` 经 `AppConfig` 全局配置注入、`ProjectPolicy` 无预算字段的现状差距；启用时需拍板 per-workspace 还是 per-app |
| 2 | F2 | backlog 第 2 条显式标注 ADR-004「超出预算暂停并等待确认」一行随预算一并暂缓 |
| 3 | F1 | backlog 第 2 条补注 agent 步级上限 max_steps=12 为独立兜底 |

以上三条均为 backlog 条目文字修订，不动代码。

## 9. 台账指针

本轮为 plan scope 评审，无代码 finding 需落 `.trae/documents/findings.md`（该文件当前不存在，本仓库 findings 台账尚未建立）。backlog 第 2 条的三处文字修订待用户拍板后另起会话执行。
