# Expert Review Round 20 — 五层命名规范复审

- **Round**: 20（前一轮 [expert-review-2026-12-03-round19.md](expert-review-2026-12-03-round19.md)）
- **Scope**: `plan` — 仅审查已落档的五层命名规范及其直接代码/ADR 依赖
- **规范载体**: `/Users/worldzhy/src/worldzhy-knowledge/memory/projects/-Users-worldzhy-src-ledger--p2-a8af98d8514124396286/project_memory.md:113-131`
- **规范 SHA-256**: `6c582f2a57ddea171467901d10e6885678c07a2d49e286a440fa906e958e1746`
- **性质**: 规范落档后只读复审；评审期间未修改规范或业务代码
- **2026-12-03 后续指针**: 本文 R20-01 的 `product-id` 口径已被 [naming-registry.md §0.1/§7](../naming-registry.md) 取代——OS 唯一标识改用 `bundle-id`，`ledger` 在 bundle-name / deep link scheme / keychain service 三面分别登记，不设跨面统一词。本文正文保持原样不改。

## §1 锚点

| 字段 | 值 |
|---|---|
| 代码证据仓 | `/Users/worldzhy/src/ledger` |
| 分支 | `dev`（非 main） |
| HEAD | `8055ab1` |
| 评审开始工作树 | 仅未跟踪 `.trae/documents/reviews/expert-review-2026-12-03-round19.md`；不属于本轮被审规范或代码证据 |
| 评审开始 | 2026-12-03 01:17:32 CST |
| 评审结束 | 2026-12-03 01:30:10 CST |
| 并行会话 / provisional | 无被审域在途改动，无需 provisional 结论 |

锚点命令：`git branch --show-current && git rev-parse --short HEAD && git status --short && date '+%Y-%m-%d %H:%M:%S %Z'`。规范文件另用上述 SHA-256 固定评审版本。

## §2 范围、主张清单与方法

**审查范围**：规范 L113-L131；R19 findings 的规范层关闭情况；IPC/事件/工具/进程入口示例；Run/Extraction/Diff 的 ADR-013/014/016 语义；公开 DTO 与所有权示例的差异；注册表和 CI 门禁的可执行性。

**明确排除**：全量公开实体注册表是否已经实现、全量 IPC/工具改名、运行时行为、构建与测试、`ledger-website`、第三方依赖。

| ID | 主张 | 判定 | 依据 |
|---|---|---|---|
| C1 | 五层结构把命名面、命名空间、所有权、格式和门禁分开 | **成立** | L113 及各层分别落在 L114-L127，不再互相替代 |
| C2 | 命名面由边界推导，并包含 OS/进程入口 | **成立（本仓已取证范围）** | L114 新增 deep link、env、keychain、externalBin、CLI，关闭 R19-03 |
| C3 | 五类命名空间及各面 allowlist 自洽 | **部分成立** | resource/system/capability/component/external 清晰，但 L118/L124 引入未定义的 `product`，见 R20-01 |
| C4 | 所有权规则可区分命令、查询、事件和工具 | **成立** | L119-L122 明确主状态转换、投影所有者、envelope 所有者和工具 axis |
| C5 | 所有权关键决定与现有 ADR 完全一致 | **部分成立** | Run/Extraction 归属性清楚；Diff 的 bounded-context 归属需补 ADR 语义指针，见 R20-02 |
| C6 | 展示格式、最长前缀和 wire 无碰撞规则可执行 | **成立** | L123-L125 明确 token-preserving 转换、`task_run` 最长前缀及 canonical/wire 唯一性 |
| C7 | 注册表与 CI 门禁既有效又不夸大能力 | **成立** | L126-L127 区分机械门禁与 owner 语义评审，关闭 R19-04 |
| C8 | 模块、生成物、手写 adapter 和外部协议分类一致 | **成立** | L115、L128-L130 关闭 R19-05/R19-06，保留快照治理 |

**方法**：主会话 Read/Grep 逐条复核；两路独立研究分别检查文法闭合与所有权示例；再由无共享推理过程的独立代理对候选 finding 做反驳。代理与主会话使用同一基础模型，属于**部分独立**复核。反驳后无候选 P1 保留。

## §3 R19 结构性 findings 复验

| R19 finding | 本轮状态 | 新规范证据 |
|---|---|---|
| R19-01 工具面双轴矛盾 | **规范层 verified** | L118/L121 显式允许 resource/capability 两类工具，并要求逐工具声明 axis |
| R19-02 聚合所有权与 app 例外 | **规范层 verified** | L116 将 resource 定义为限界上下文；L119/L122 明确所有权表和 app=system 投影 |
| R19-03 遗漏 OS/进程入口 | **规范层 verified** | L114 已纳入进程与 OS 集成面 |
| R19-04 语义门禁缺注册表 | **规范层 verified** | L126-L127 定义精确注册项、机械测试和语义评审边界 |
| R19-05 手写 API adapter 误分类 | **规范层 verified** | L115 将生成物与手写适配器分开 |
| R19-06 同层不混轴不可执行 | **规范层 verified** | L128 允许 crate 根混放领域/基础设施，只约束专门分组目录 |

这些结论只表示**规范缺陷已关闭**，不表示代码、注册表或契约测试已经实施。

## §4 结论摘要与评分

| 维度 | 评分（1–5） | 结论 |
|---|---|---|
| 架构分层 | 5/5 | 五个关注点独立，上一轮结构性矛盾消失 |
| 命名空间与所有权 | 4/5 | resource/system/capability 分轴清楚；残留 `product` 分类笔误 |
| 格式与契约 | 5/5 | 最长前缀、URI 格式、wire 无碰撞均可机械验证 |
| 测试与门禁 | 5/5 | 不再声称 CI 自动推导业务语义，注册表职责明确 |
| ADR 治理 | 4/5 | Diff 的结果族与限界上下文归属需要一条显式指针 |

**总评**：五层结构通过本轮对抗性复审，无 P0/P1。剩余为局部文档一致性问题，不构成继续完善规范或执行独立批 2a 的阻断项。批量 IPC/工具改名仍应先完成完整注册表和逐条映射，而不是把「结构通过」理解为「映射已审完」。

## §5 P0 / P1

无。候选 P1 均经反驳撤回，见 §7。

## §6 P2

### R20-01　`product` 被允许使用，但未纳入命名空间类型或独立定义

- **Severity**: P2（局部分类不一致）
- **暴露面**: docs/plan
- **证据**: L116 只定义 resource/system/capability/component/external；L118 却允许进程与 OS 集成使用 `component/resource/product`，L124 又有 `<product>://<namespace>/<action>`。
- **反驳结论**: 问题成立，但只是 allowlist 与产品标识定义遗漏，不影响其他面的分类。
- **修复方向**: 将 product 改为独立应用标识 `product-id=ledger`，不要把它加成第六条业务命名轴；进程与 OS 集成的 namespace allowlist 保持 component/resource，deep-link grammar 单独引用 product-id。

### R20-02　Diff 的结果族语义与 data 限界上下文归属缺少 ADR 指针

- **Severity**: P2（文档语义一致性）
- **暴露面**: docs/plan
- **证据**:
  - 新规范 L122 将 Diff 归 `data`，AnalysisRecord/ReviewEntry 归 `analysis`。
  - [ADR-014](../decisions/014-events-aggregates-and-records.md) L11-L20 将 Diff 定义为分析结果独立聚合。
  - [ADR-016](../decisions/016-analysis-results-and-review.md) L17-L25 进一步明确 Diff 与 AnalysisRecord 同属分析结果族、但为独立聚合。
  - [ADR-013](../decisions/013-record-diff.md) L120-L126 已确定工具名 `data.diff`。
- **判定**: 这不是所有权规则自相矛盾。「分析结果族」是语义分类，`data` 是 bounded-context 所有权，两者可以不同；现有 ADR 也没有把 Diff 分给 `analysis` namespace。但新规范首次显式拆分所有权，应说明两条轴为何不同。
- **修复方向**: 在相关 living 决策文档或 ADR header/addendum 中记录：Diff 属于分析结果族，同时其 dataset 操作与生命周期由 data namespace 拥有；不改写 ADR-013/014/016 的历史正文。

## §7 误报剔除与降级

| 候选结论 | 处理 | 理由 |
|---|---|---|
| 缺少受控动词表使 IPC CI 门禁失效 | **撤回** | `<verb>` 是文法槽位；L126-L127 只承诺词形、精确注册和评审门禁，没有承诺自动判断动词语义。受控动词表可作为增强，不是现有结构成立的前提 |
| 所有权示例不是实际 Rust type，因此必然违反一词一义 | **撤回** | L122 给的是概念所有权标签，不是要求创建同名 Rust type；聚合、值对象、DTO、DB row 可有不同表面名。完整注册表负责显式映射 |
| Diff 归 data 与 ADR 的分析结果定义必然冲突 | **降为 R20-02 P2** | 结果族和 bounded-context 是不同轴；ADR-013 已有 `data.diff`，但需要补显式语义指针 |
| `product` 问题重新打开 OS/进程面缺失 | **撤回扩大解释** | OS/进程面已经存在；这里只是 product-id 的分类笔误 |

## §8 已核验通过的规范不变量

- **resource 不再等于单个聚合根**：一个限界上下文可拥有多个聚合，一个聚合只能有一个 owner。
- **app 不再伪装成资源域**：只拥有 AppSnapshot/TraceGraph 等跨资源投影。
- **工具双轴合法且可审计**：每个工具必须声明 resource 或 capability，不再要求整个工具面单轴。
- **命令与查询分开归属**：命令看主状态转换，查询看投影契约，不按返回 DTO 猜测。
- **事件看 envelope 所有者**：AgentEvent 归 conversation 的推导与会话边界一致。
- **IPC 不使用首段猜域**：`task` 与 `task_run` 由最长前缀或精确注册项区分。
- **wire 转换必须无碰撞**：canonical name 与模型 wire name 都要求唯一。
- **CI 能力边界诚实**：机械一致性由测试保证，业务 owner 由完整注册表和评审保证。
- **生成物与手写 adapter 分离**：`api.ts` 不再被误当成生成文件。
- **crate 根允许领域与基础设施模块并存**：不再施加不可执行的同层单轴要求。
- **OS/进程入口已成为一等命名面**：deep link、keychain、env、externalBin 不再无处归类。

## §9 覆盖率清单

**已审**：新规范全部条款；R19 全部 findings 的规范层关闭；IPC 查询示例 `app_snapshot`；AgentEvent 会话归属；RunRecord/Extraction/Diff 的 ADR 链；公开 DTO 与所有权标签差异；工具 axis；URI/IPC/env 文法；注册表与测试责任。

**未审**：完整公开实体清单、逐条 IPC/工具改名映射、注册表实现、契约测试实现、运行时行为、构建、全仓安全、`ledger-website`。

## §10 修复优先级

1. 修正 R20-01 的 product-id 定义，属于局部规范编辑。
2. 为 R20-02 补 Diff「结果族 vs bounded-context」的 ADR pointer/addendum。
3. 建立覆盖全部公开实体的注册表，再逐条审查 IPC/工具映射；不能用本轮结构通过替代映射审查。
4. 批 2a 的孤儿 prompt 删除保持独立，不受本轮 P2 阻断。

## §11 台账指针

R20-01、R20-02 状态均为 `open`。R19-01 至 R19-06 在本轮标记为**规范层 verified**，代码落地不属于该状态。仓内仍无独立 `.trae/documents/findings.md`，本报告作为 round-20 时点台账；后续状态由新评审或 addendum 记录，不改写本快照。
