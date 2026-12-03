# 035 工具面命名轴与命名闭集

- 状态：已接受
- 日期：2026-12-03
- 相关：ADR-007（工具面与审批语义）、ADR-024（crate/组件词源）、ADR-032（统一 Parquet 存储）
- 取代：命名注册表 §1.1 "领域.动作" 句，改为本文域判据 + 闭集
- 依据：命名注册表 R19/R20 评审；批次 A 完成后对 NRM-01/02/05/08/10 的逐项裁决取证

> **修订（2026-12-03）**：本 ADR 的决策一（域判据）、决策二（域闭集）、决策三（逐工具落点）已被 [ADR-036](./036-domain-criterion-source-axis.md) 取代：数据工具改为按数据来源分域，`data` 域解散为 `dataset`，`data.extract→connection.extract`、`connection.query→connection.preview`、`data.query→dataset.transform`、`data.diff→dataset.diff`。决策四（NRM 裁决关系）与执行门禁为当时记录，保留不变。

## 背景

批次 A 已完成并本地提交（`63ed973`–`f6b37ca`），覆盖 NRM-03、04a、04b、07（测试部分）、09。批次 B 需要为 NRM-01/02/05/08/10 做语义裁决，然后执行工具/IPC/事件纯改名与遗留清理。

注册表 R19-01 暴露了深层矛盾：

1. 原注册表 §1.1 写"工具入口命名已定：`data.discover / data.extract / data.diff`，统一走「领域.动作」轴"。但 `data.query` 与 `db.query` 同时存在，前者操作本地 DatasetRef 并产出 QueryRecord，后者操作外部 Connection 并产出 CSV——二者没有共同的"领域"，因此 R18 的 `db.query → data.query` 改名无法执行。
2. 其余工具的命名空间各自落入不同轴：`project.*`（工作区目录）、`task.*`（任务聚合）、`skill.*`（技能资产）按对象所有者；`http.fetch`（R18 拟）、`mcp.call`（R18 拟）、`compute.run`（注册表 L203 钉住）按协议或能力通道。注册表之前的"领域.动作"句没有把这两套命名统一在一个可机械化的判据下。
3. 原决策尝试用"双轴并存 + 逐条登记 axis=resource|capability"来兼容两边，但这等于把矛盾登记下来而非消除。读者每次看到一个前缀都要先判断它是"域"还是"通道"，同一命名面出现两种读法，直接违反"同一概念一种拼法"。

本 ADR 定义一个机械化判据，同时解决三件事：轴的唯一性、`db.query` 的落点、`data.query` 的缺位。

## 决策一：单轴 + 机械化域判据

> 工具名 = `<域>.<动词>`，命名**只有一套轴**，不存在"能力轴"。域由操作对象或产物聚合所属的业务域唯一决定。

**域判据（唯一入口）**

1. 工具**写入一个持久化聚合**（行、文件、记录、目录）→ 取该聚合的业务域。
2. 工具**不写聚合、但明确作用于一个聚合实例**（比如对 Connection 做 SQL）→ 取被作用聚合的域。
3. 以上两条都不满足 → 唯一例外：`http.fetch`（通用 HTTP 客户端，任意 URL，无聚合无记录），命名空间取**稳定接入族名**（`http`），不取实现名（`reqwest`）或产物形态名（`web`）。

判据 3 是显式例外，不推广。目前只有 `http.fetch` 一个成员；以后每出现第二个候选都必须单独裁决：要么它也有自己的稳定接入族名（比如 `grpc`），要么说明判据本身已撑不住、需要重新开 ADR。

**动词小集（闭集）**

`read / write / query / discover / extract / diff / fetch / call / run / finalize / create / inspect`——大约 12 个，小集之外不允许造新词。当前所有工具的动词都已在小集内。

## 决策二：域闭集（2026-12-03）

| 域 | 覆盖的聚合/对象 | 注册成员（当前/计划） |
|---|---|---|
| `project` | 项目目录文本文件 | `project.read` / `project.write` |
| `connection` | 外部连接配置、catalog、凭证引用、只读 SQL 探针、MCP action | `connection.query` / `connection.discover` / `connection.call` |
| `data` | 本地 DatasetRef、ExtractionRecord、DiffRecord、QueryRecord、水标 | `data.extract` / `data.diff` / `data.query`（新增） |
| `http` | 无聚合；任意 HTTP 请求与响应 | `http.fetch`（唯一例外） |
| `compute` | 容器化 ad-hoc 执行、RunRecord、Snapshot、checks | `compute.run` |
| `task` | Task DAG、TaskRunRow、TaskRunDto、deliverable 状态 | `task.finalize` / `task.inspect`（待裁决） |
| `skill` | Markdown 技能文件 | `skill.create` |
| `model` | 模型端点设置、显式调用入口 | `model.infer`（隐藏，不 chat-exposed） |

**闭集规则**：以后每加一个新域必须说明为什么不能归入现有 8 个。协议名（http、mcp、duckdb）只能进入 `http` 这一个例外域，不得再作为新域扩展。

## 决策三：逐工具落点（与 R19-01 矛盾的结论）

| 现名 | 判据 | 目标名 | 与注册表 L203/R18 的差异与依据 |
|---|---|---|---|
| `project.read` / `project.write` | 写入项目目录文件 | **不变** | — |
| `db.query` | 作用于 Connection（不写记录） | **`connection.query`** | R18 原定 `data.query` 取消，因 IPC `data_query` 正确使用该域 |
| `data.discover` | 写 `connections/<id>/catalog.json`（Connection 元数据） | **`connection.discover`** | 原在 `data` 域；catalog 是 Connection 的发现产物，不是 data 聚合 |
| `data.call` | 作用于 Connection（MCP action 是 Connection 的一种能力） | **`connection.call`** | R18 原定 `mcp.call` 取消，因 MCP 是 ConnectionKind，不是独立域 |
| `data.extract` | 写 ExtractionRecord + 统一 Parquet | **不变** | — |
| —（缺） | 写 QueryRecord（本地 DatasetRef SQL） | **新增 `data.query`** | IPC `data_query` 的模型面入口；无此工具则模型无法对已抽取数据做 SQL 分析 |
| `data.diff` | 写 DiffRecord + 统一 Parquet | **不变** | — |
| `data.fetch` | 无聚合无记录 → 例外 | **`http.fetch`** | R18 原定 `http.fetch` 确认；`web.fetch` 被否决（取的是任意 HTTP，不是网页） |
| `container.run` | 写 RunRecord + Snapshot + checks | **`compute.run`** | 注册表 L203 已钉住；推翻了 `run.start` / `run.execute` 动宾重复修补 |
| `task.finalize` | 写 task 状态 + deliverable DAG | **不变** | — |
| `skill.create` | 写 SKILL.md | **不变** | — |
| `model.infer` | 隐藏；显式端点调用 | **不变** | — |

**与原注册表 L1/R18 的三处关键差异**

1. **`connection.discover`**：原在 `data` 域，因它写的是 `Connection` 的 `catalog.json` 而不是 data 聚合。data 域的 discover 会误导读者以为在发现 DatasetRef——但 DatasetRef 是抽取产物，不需要 discover。
2. **`connection.call`**：R18 原定 `mcp.call`，被否决，因 MCP 只是 `ConnectionKind` 的一个枚举值。MCP action 的调用目标是一个 Connection 实例，不是 MCP 协议本身。
3. **`connection.query` / `data.query` 并存**：外部 SQL 探针无记录，归 Connection；本地 DatasetRef SQL 建 QueryRecord，归 data。二者是对象不同的两个查询动词，不再冲突。

## 决策四：与 NRM-01/02/05/08/10 的裁决关系

本 ADR 是这些裁决的**架构基线**；各条业务/行为裁决在本 ADR 之后落结论：

| 条目 | 本 ADR 落位 | 业务裁决独立提交 |
|---|---|---|
| NRM-01 | `db.query → connection.query`；IPC `data_query` 保留给 `data.query`（新增） | 无 |
| NRM-02 | — | 删除死类型 `TaskRunOutcome`（零消费者）；注册表登记 `TaskRunRow/Dto`（task_run）与 `RunRecord`（run）为两个不同聚合 |
| NRM-05 | — | (a) `nw-oauth-*` → `oauth-*` + ADR-026 dated addendum；(b) `LEDGER_QUERY_BIN` → `LEDGER_TABULAR_ENGINE_BIN`；(c) `connector-runtime` 不改，登记为 ADR-024 取代 ADR-018 规则 |
| NRM-08 | — | `delete_extraction`/`delete_diff` 对齐 `prune` 语义：删行 + 无共享 hash 时删 blob；独立行为变更提交 |
| NRM-10 | — | 删除 `reference` 表、`deliver-pending` 路径与守卫、`parquet.ref_count` 三函数；独立结构清理提交 |

## 被否方案

| 方案 | 否决理由 |
|---|---|
| 双轴并存 + 逐条登记 `axis = resource | capability` | 把矛盾登记下来而非消除；读者每次读前缀都要判断轴 |
| `http.fetch` 改 `web.fetch` | 取的是任意 HTTP API/JSON/CSV/二进制，不是"网页"；`web` 语义错误 |
| `data.fetch` 改 `mcp.call` | MCP 是 Connection 的一个枚举值，不是独立域；R18 原定被否 |
| `container.run` 改 `run.start` | 动宾冗余；注册表 L203 已钉 `compute.run`，推翻 `run.start` 修补 |
| `db.query → data.query`（原 R18） | 与 IPC `data_query` 语义冲突；IPC 正确使用该域 |

## 与 ADR-007 的关系

ADR-007（`007-external-tools-and-approval.md`）决策三已经定义了审批边界（本地读写 / 入站读取 / 出站写入 / 容器执行），但未定义命名轴。本 ADR 是**命名层的补充**，不改变 ADR-007 的审批语义；二者正交：域判据决定前缀，审批边界决定 PreparedCall.category / permanent_allowed / impact / reversible。

建议 ADR-007 header pointer 指向本 ADR，取代原"领域.动作"句的独立表述。

## 执行门禁

批次 B 必须先落本 ADR，然后：

1. 独立行为/结构清理提交（NRM-02 删除、NRM-05(a)(b)(c)、NRM-08 行为对齐、NRM-10 删除），各带测试。
2. 纯工具改名提交一次覆盖全部 12+1 个工具：canonical 名、PreparedCall.tool/target、schema properties、system prompt 中英文段落、policy 测试、audit 测试、i18n labels、wire 测试；`POLICY_VERSION` 4→5。
3. 注册表更新：§8 状态表全部关闭，§1.1 替换为本 ADR 引用，逐 Surface 目标名按本 ADR 落地。

批次 A 7 个提交（`63ed973`–`f6b37ca`）保持未推送；批次 B 完成后分批推送，纯改名与行为变更严格分开。
