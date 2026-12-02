# 028 任务单向性：执行任务与还原任务是两种独立 task

- 状态：已采纳
- 日期：2026-11-29
- **supersedes：ADR-027**（027 把回滚当成 write_back 的 mode 变体与 execute 的影子，本 ADR 推翻该模型）
- **部分被取代：ADR-030**（本 ADR 正文中所有把系统层执行单位写作 `Apply` 的表述——含第 129、131、149-162、164、171、178、180-233 行——均以 ADR-030 为准；系统层真名改为 `Deliver`，`Apply` 不再作为系统层或业务层术语。正文保留为历史文本）
- **修订（2026-12-01）**：task / task_run 状态机定稿并落地——`task` 三态（exploring / deliverable / archived），`task_run` 按 phase 分叉（exploring 期 `dry_running → ready/cancelled`；deliverable 期 `running → awaiting_confirmation → completed/failed/cancelled`）。原 `analysis_run` + `deliver_run` 两表合并为 `task_run` 单表（phase 字段区分）。本文「硬终点」与「task 状态机」两节已同步为当前口径。
- 相关：ADR-019（回滚分档与两道闸门）、ADR-023（编排归位）、ADR-006（运行留痕）、ADR-029（SQLite 元数据存储）
- 依据：2026-11-29 用户四次澄清拍板；2026-12-01 task/task_run 状态机定稿

## 背景

ADR-027 把「回滚」设计为 `WriteBackMode::Rollback`——同一个 write_back 操作的反向模式，且 `finalize_rollback` 强制「必须先有 forward execute record 才能 rollback」，并以 `rolls_back_run_id` 把还原锚定在「被撤销的那次执行」上。

用户四次澄清推翻了这个隐含前提：**回滚不是执行的影子，也不是同一个操作的变体**。

## 决策：task 是单向、一件事、可独立存在

一个 task 只做一件事，要么执行成功、要么执行失败。它**单向**，不存在「同一个 task 有两个方向」：

| task 类型 | 业务含义 | 数据方向 | 可否独立存在 |
| --- | --- | --- | --- |
| **执行任务（execute task）** | 把数据传回业务系统数据库 | 正向写回 | 是 |
| **还原任务（restore task）** | 把数据库某些记录**还原到某个还原点** | 用还原点恢复 | 是 |

**两者是不同的 task 类型**，不是同一个操作的两个 mode。一个 task 可以只有执行、可以只有还原、也可以两者都有——但「都有」是指**两个独立 task 的松散分组**，不是一个 task 内部两个方向。

## 决策：task = 一个执行单位（2026-11-29 定稿）

**task 就是一个执行单位**，不提前把 task 设计成「能包多个执行单位的容器」。

- 一个 task 只跑一个执行单位（execute 或 restore）。
- execute task 和 restore task 是平级独立的 task，各自单向。
- 「task 之上的组合包装」（把多个 task 分组、编排、配对）留给未来真出现时再加，本期**不做容器层抽象**——遵循未上线系统不超前抽象原则。
- 「执行任务与还原任务配成一对」本期落地为**两个独立 task 的松散分组**（视图层概念），不是一个 task 壳内的两个 pass。

## 决策：执行单位类型是业务层抽象目录（2026-11-29 补充）

执行单位的类型谱系——**执行（execute）、还原（restore）、同步、归档、校验……**——是**业务层的一层抽象**，不是系统层的容器：

- 它的作用是**帮助用户快速构建想要的 task**：用户从类型目录里挑一种执行单位，系统预填对应的输入结构（execute = 批次+目标库；restore = 还原点+目标库；同步 = 源+目标；……），降低从零拼 task 的门槛。
- 它**不改变「task = 一个执行单位」的系统粒度**：每个目录项仍然是一个独立 task，不是「一个 task 壳下挂多个 pass」。
- 它是**可扩展的目录**，不是封闭枚举：新业务场景需要新执行单位时，向目录加一项即可，不需要动 task 的底层模型。
- 系统层（wire 契约、留痕、connector 通道）对每种执行单位一视同仁，不因类型不同而改变 task 单向、独立、可留痕的本质。

## 决策：还原点（snapshot）是一等实体，内容寻址（2026-11-29 定稿）

还原点不是 execute 的附属路径，而是**独立、可被多个 task 引用的一等实体**：

- **内容寻址**：execute 落 before-image 时计算内容哈希（sha256），以 `.ledger/snapshots/<sha256前12位>.parquet` 落盘。同一内容只存一份——重复 execute 命中已存在哈希文件即跳过写盘。
- **多 task 共享**：一个 snapshot 可被任意多个 restore task 引用；restore task 的输入存 `{ snapshot_hash, target_connection, target_table }`，不存路径。
- **执行前校验**：restore 执行前重算该哈希文件的 sha256，不一致（文件被覆盖/篡改/缺失）即拒绝还原并报错——这是「回滚数据 = execute before-image 同一批」的可验证保证。
- **手动删除**：snapshot 用完后支持手动删除；引用该 snapshot 的 task 在删除后执行会因哈希校验失败而拒绝（fail-closed），不会静默还原到错误数据。
- 落盘范式复用仓内既有内容哈希机制（extraction 落盘的 content_hash 缓存键与校验）。

## 决策：业务层快速派生方法（2026-11-29 补充）

在业务层类型目录之上，还可以包装**从已有执行单位快速派生另一种执行单位 task 的方法**：

- **典型例**：通过某个执行任务（execute task）**推导出它的还原任务（restore task）**——系统自动把该 execute 落的 before.parquet 填进 restore task 的「还原点」输入，用户一键得到一个独立的 restore task。
- 派生出来的两个 task **仍是独立实体**：restore task 的输入是真实的还原点引用（before.parquet 路径），不是「内嵌血缘指向 execute」。派生只是构造期的填表助手，不是运行期的强制关联。
- 这正是「配对 = 松散分组」的落地工具：派生产生的 execute/restore 两个 task 在视图层天然成组，用户也可以随后解除这种关联、或把还原点换成自己脚本造的快照。
- 快速方法不反向作用于系统层：它不改变 task 单向、独立、可留痕的本质，只是降低「从零拼 restore task」的门槛。

## 决策：配对 = 松散分组，非强制血缘

执行任务和还原任务**可以有关联，也可以没关联**。关联是广义的、松散的分组：

- 不是系统自动配对。
- 不是 record 内嵌的强制血缘字段。
- 用户可以把任意执行任务和任意还原任务归为一组，也可以不归。

## 决策：还原点是独立实体，两种产生方式

还原任务的输入是「一个还原点引用 + 目标库」。还原点**独立于任何 execute 历史**，产生方式：

1. **用户自己写逻辑脚本产生**的还原点。
2. **借用执行任务的 before-image**（execute 时自动落的 before.parquet）。

方式二是方式一的特例：before.parquet 只是「众多还原点来源之一」，不是还原任务的唯一前置。还原任务**不依赖「之前有没有 execute」**。

## 对已实施代码的返工判定（2026-11-29 取证）

以下已推送内容（`9cbe8e8` 契约层、`c3a093c` 控制面编排）方向错误，待重构：

| 已实施 | 错误根因 | 返工方向 |
| --- | --- | --- |
| `WriteBackMode::Rollback` 枚举变体 | 把还原锁成 write_back 的 mode | 删除该变体；还原是独立 task 类型 |
| tools 层 `data.write_back` 的 `mode=rollback` 分支 | 同一个 tool 处理两种 task | 另起独立 restore tool（如 `data.restore`） |
| `finalize_rollback` 复用 forward.plan | 还原任务输入是还原点引用，不读 forward record | 重写为「读还原点 → 还原目标库」 |
| `WriteBackRecord.is_rollback` / `rolls_back_run_id` | 还原是独立 task，不该嵌在 write_back record | 归 restore 侧独立留痕；删除强制血缘字段 |
| `read_last_record` 强制「必须有 forward record」 | 还原任务可独立存在 | 删除前置依赖 |

## 跨宿主检验

- 还原任务复用 connector 的写通道（目标库恢复），但 wire 上是独立操作，不经过 write_back 的两道闸门——还原点本身已是「用户确认过的快照」。
- 松散分组是视图层概念（把相关 task 归组展示），不侵入 wire 契约与留痕模型。
- 未上线系统无数据迁移包袱：上述已推送代码可直接重构，不做兼容。

## 影响

- ADR-027 正文保留（历史快照），但其决策一/三/四被本 ADR 推翻。
- 下一里程碑：按本 ADR 重构契约层与控制面编排；新增独立 restore task 类型与 tool；前端提供「还原任务」独立入口，执行任务与还原任务在视图层松散分组。

## 术语定稿（2026-11-29 最终版）

### 分层模型

```
Task（用户先立项，有明确目的）
├── 业务标签: write_back / restore / ...   // 预填模板名，不是系统层类型
├── Analysis（只读探索活动：读客户库、写脚本、试算，产出物料）
└── Apply（把数据产物作用到客户系统）
      └── 物料输入大概率来自所属 Analysis 的产出（物料血缘可追溯）
```

**核心不变量**：

- 用户先有目的、先立项成 Task——不存在无目的的自由草稿；Analysis 是 Task 下的探索活动，不与 Task 平级。
- Run 的输入物料大概率来自同一 Task 下的 Analysis 产出；该物料血缘需可追溯。
- Run 不带 kind——一次执行留痕本身不分类。

### 术语对照表

| 概念 | 命名 | 说明 |
| --- | --- | --- |
| 一次实际执行的留痕 | **`run`**（`RunRecord` 保留） | `execute` 作为动词不升格为类型名；run 与 execute 同义，只留 run |
| **系统层任务** | **通用任务**——统一生命周期（Analysis → Apply → 固化） | 系统层只有一种任务，不分类型 |
| **业务层标签** | `write_back` / `restore` / 归档 / ... | 业务标签，预填模板、帮助用户快速建任务；不是系统层类型。`write_back` 作为业务标签名保留，语义：取出客户数据→处理→写回原表 |
| Analysis | Task 下的只读探索活动 | 不是与 Task 平级的功能区；连接器访问天然只读 |
| **系统层命令/类型** | **`Apply`**（wire 命令、plan、tool 一律用 Apply） | 系统层写回客户库的通用执行单位；旧名 `WriteBack*` 全部改名归位，不再与业务标签同名 |
| restore | 业务标签：通用任务的输入是 snapshot 引用（而非 DAG 产物） | 不是独立 task 类型，是通用任务的一种预填模板 |

### 业务标签推荐写策略（2026-11-29 定稿）

业务标签携带「推荐默认写策略」——系统给默认值，用户可改（推荐不强制）：

| 业务标签 | 推荐写策略 | 场景 |
| --- | --- | --- |
| `write_back`（取出→处理→写回） | `UpdateListed` 或 `UpsertListed` | 处理后的数据通常是更新已有记录 |
| `restore`（快照还原） | `UpsertAndDeleteNotListed` 或 `DeleteListed` | 还原到某状态——目标表应匹配 snapshot |
| 新增一批 | `InsertListed` | 纯新增，不动已有 |
| 清理/归档 | `DeleteListed` 或 `DeleteAll` | 删除类操作 |

**不变量**：系统给默认推荐值；用户明确指定其他策略时以用户为准。

### 改名：BatchStrategy → WriteStrategy（2026-11-29 定稿）

旧 `BatchStrategy` 改名为 **`WriteStrategy`**——交接物已从「batch」改为「数据产物（DAG 产出 parquet）」，不再预设输入形态。变体名不动（InsertListed / UpdateListed / UpsertListed / ...）。注释里「batch rows」改为「数据产物行」或「产物行」。

### 改名：WriteBack* → Apply*（2026-11-29 用户拍板定稿）

`write_back` 已固化为业务层标签名（预填模板），系统层不得与之同名。系统层写回客户库的通用执行单位统一命名为 **Apply**：

| 旧（系统层） | 新（系统层） |
| --- | --- |
| `Request::WriteBack` | `Request::Apply` |
| `WriteBackRequest` / `WriteBackResponse`（protocol） | `ApplyRequest` / `ApplyResponse` |
| `WriteBackPlan` / `WriteBackOutcome` / `WriteBackMode` | `ApplyPlan` / `ApplyOutcome` / `ApplyMode` |
| `Connector::write_back()` | `Connector::apply()` |
| `data.write_back` tool / `DataWriteBackTool` | `data.apply` tool / `DataApplyTool` |
| 类型/模块路径 `write_back.rs` | `apply.rs` |

**保持不变**：业务标签 `write_back`（task 模板预填名）、`ActivityKind::Apply`（活动盖章，已是 Apply）、`WriteStrategy`（已改名完毕）。

### 旧概念作废清单

| 旧 | 处置 |
| --- | --- |
| `RunKind` 枚举（`Analysis` / `WriteBack`） | **作废**——run 不带 kind；`Analysis` 升格为 Task 下探索活动，`WriteBack` 降级为业务标签 |
| 连接器 fail-closed 旧判定（`run_kind != WriteBack` 即拒开可写连接） | **改为按活动类型判定**：Analysis 活动天然只读、不可写；Apply 活动可写。直接在 wire 请求上携带活动类型（analysis / apply） |
| `WriteBackMode::Rollback` 枚举变体 | 删除——restore 是通用任务的业务标签，不是 mode |
| `WriteBackRecord.is_rollback` / `rolls_back_run_id` | 删除——restore 是通用任务，不强制血缘 |
| `data.write_back` 的 `mode=rollback` 分支 | 删除——restore 作为通用任务，输入是 snapshot 引用；工具整体改名为 `data.apply` |
| `finalize_rollback` 复用 forward.plan | 重写为「读还原点 → 还原目标库」 |
| `read_last_record` 强制「必须有 forward record」 | 删除前置依赖——restore 任务可独立存在（输入是 snapshot，不是 forward 产物） |

**命名收敛结论**：系统层只有通用任务；业务标签（write_back / restore）只是预填模板，不是系统层类型。重构工作量 = 删错加的 mode 变体/血缘字段 + RunKind 作废改按活动类型判定可写 + 系统层 `WriteBack*` → `Apply*` 全量改名（业务标签名与系统层命令名分离）。

## Analysis / Apply 建模（2026-11-29 定稿）

### 业务词对齐

Analysis 与 Apply 是同一业务轴上的一对活动：

| 活动 | 业务定义 | 输入 → 输出 |
| --- | --- | --- |
| **Analysis**（多次） | 只读探索：用脚本或其他形式把客户库数据**处理成一个「数据产物」** | 客户库数据 → 数据产物 |
| **Apply**（多次） | 把某个数据产物**作用到客户系统** | 数据产物 → 写回客户库 |

- `run`（RunRecord）保留为内部容器执行留痕（agent 黑盒），不与业务活动并列；Analysis / Apply 是用户可见的业务事件。

### Apply 的两道闸门（2026-11-29 定稿）

Apply **保留两道闸门**（沿用旧 write_back 已实现机制）：

1. **第一道闸门：dry-run 预检**——执行前先 dry-run，展示将影响的行数/预览，用户审批后才进入执行。
2. **第二道闸门：执行前重跑 N/M 比对**——真正执行前再跑一次预检，比对行数是否与审批时一致；漂移即阻断（审批依据已过期）。

即使数据产物已经过用户确认，Apply 到客户库仍必须走这两道闸门——「用户确认产物正确」和「执行时目标库状态未漂移」是两个独立的安全保证。

### 交接物：数据产物（原称「数据版本」）

- **数据产物**是 Analysis 与 Apply 之间的正式交接物——DAG 跑出来的物化 parquet 文件。
- **唯一识别号 = 内容哈希（sha256 前 12 位）+ 日期时间**：
  - 内容哈希唯一识别这批数据（同内容同号，天然去重）
  - 日期时间辅助人类理解（这批数据是什么时候跑出来的）
  - 示例：`ab12cd34ef56 · 2026-11-29 14:30`
- **废弃「版本号递增」机制**（V1/V2/V3）——它预设了「同一批数据迭代更新」，但实际业务涵盖「更新」和「新增一批」两种；递增号对「新增一批」误导。
- Apply 引用「哪个数据产物」（哈希 + 时间戳），不引用「哪次 Analysis」。

### 数据产物与 snapshot 的关系

两者物理形态都是 parquet，都用内容哈希标识，但**是两个独立实体**：

| | snapshot（还原点） | 数据产物（DAG 产出） |
| --- | --- | --- |
| 方向 | 客户库 → before-image（还原用） | DAG → 产物（写回用） |
| 用途 | 把客户库还原到某状态 | 把数据写回客户库 |
| 内容 | 客户库某表的旧值 | DAG 跑出来的新值 |

### 数据产物备注与保留策略（2026-11-29 定稿）

- **备注**：用户可给数据产物写备注（如「这批是双十一前的基线」），数据产物元数据加 `note` 字段。
- **FIFO 保留**：每个任务默认保留 **50 个数据产物（批次）**；超出后最早的自动淘汰（FIFO）。

### 「一次 Analysis」的建模

- **动作流**（读库/写脚本/试算/废弃）复用既有 `AgentEvent` 会话事件，是探索过程，**不要求可复现**。
- **废弃动作**：不进入可复现流程，不固化——试错是过程噪音。
- **边界**：「一次 Analysis」= 从开始探索到定稿某个数据版本；定稿产出的数据版本 Vn 即该 Analysis 单元的身份。
- **迭代循环**：Analysis→产出版本 V1 → Apply 作用 V1 → 不满意 → Analysis→产出版本 V2 → Apply 作用 V2 → ...
- **物料血缘**：Apply N → 引用版本 Vn → Vn 来自 Analysis M。

### 定稿脚本集合如何形成（2026-11-29 定稿）

**形态**：定稿脚本集合 = 一条「客户库数据 → 数据版本」的**有效链路（DAG，可带分叉与汇合）**。
- 节点 = 一个数据转换 + 绑定脚本；边 = 数据依赖（某节点输出喂给下游节点）。
- 废弃动作天然出局——它不在「客户库 → 数据产物」这条生效链上。

**DAG 物理 schema**（标准定义）：

```jsonc
{
  "nodes": [
    {
      "id": "node_b",                    // 节点唯一标识
      "script_path": "scripts/step_b.py", // 绑定脚本（工作区相对路径）
      "inputs": ["extraction:orders"],    // 输入：来源锚（客户库抽取）或上游节点产物
      "outputs": ["artifacts/b.parquet"] // 输出：中间产物路径
    }
  ],
  "edges": [
    { "from": "node_b", "to": "node_c", "via": "artifacts/b.parquet" }
    // 边 = 数据依赖：B 的输出喂给 C
  ],
  "entry": "extraction:orders",            // 输入锚（可刷新的客户库数据源）
  "exit": "artifacts/final.parquet"      // 最终数据产物路径
}
```

- 节点 = 一个数据转换 + 绑定脚本；边 = 数据依赖（某节点输出喂给下游）。
- 输入锚是「可刷新的客户库数据源」——重跑时输入换成最新抽取数据。
- 支持分叉（一个输出喂给多个下游）与汇合（多个输入合成一个输出）。

**触发**：用户说「这个版本满意，定稿」→ AI 提炼链路。不是用户手挑文件，也不是 AI 主动提议。

**提炼方法 = 双路交叉验证**：

```
用户说「版本 Vn 满意，定稿」
  ↓
AI 双路独立推导链路：
  ├── 甲·机械路：从文件 IO 痕迹（谁读哪个中间文件、写哪个中间文件）推出依赖 DAG
  └── 乙·语义路：从对话/脚本意图理解推出依赖 DAG
  ↓
比较两路 DAG：
  ├── 一致 → 给出高置信 DAG，呈现用户确认 → 固化为定稿脚本集合
  └── 不一致 → 高亮分叉/冲突点，提醒用户人工裁决，AI 不自行定稿
```

**不变量**：AI 不凭单一路径定稿——机械证据与语义理解交叉印证；分歧必须上升给用户。可复现的链路必须可审计，每一步能追溯到真实文件 IO。重跑该链路（输入换成刷新后的客户库数据）→ 产出新数据版本 V(n+1)。

### 候选 DAG 池与数据版本（2026-11-29 定稿）

```
一次 Analysis 会话内：
  AI 从不同方式/角度生成多个候选 DAG（DAG-A / DAG-B / DAG-C）
    ↓
每个 DAG 独立测试 → 产出一个数据版本（V_a / V_b / V_c）
    ↓
用户对比各版本 → 选一个保存（正式数据版本）
    ↓
选中的 DAG + 保存的版本 → 用于 Apply
```

**关键不变量**：

- **双路交叉验证只是生成候选 DAG 的方法之一**——不是唯一路径；AI 可从其他角度生成更多候选。
- **DAG 测试产物 = 数据版本**（物化 parquet），用户可保存/不保存。
- **DAG 与数据版本配对绑定**：测试 DAG-A 产出 V_a，V_a 绑定 DAG-A；用户选 V_a 保存 = 同时选定 DAG-A 为正式执行 DAG。
- **未选中的 DAG 及其版本不废弃**——保留在该 Analysis 下，用户可改主意。
- **最终选型权在用户**——AI 只负责生成候选与测试，用户拍板哪个用于 Apply。

### 探索期版本与定稿验证（2026-11-29 定稿）

**探索期不是"偶然试算"**——用户有自己的思路，只是还没一次成型。探索期的 DAG **本来就是固定的**（用户心里有一条链路，只是还没被显式化）。

```
用户按自己思路走了一遍 → 得出 V_explore（用户思路的物化）
  ↓
AI 把这条思路显式化成 DAG（不是"从偶然中提炼"，是"把已存在的链路显式化"）
  ↓
DAG 重跑 → 得出 V_formal（显式化后 DAG 的物化）
  ↓
对比 V_formal 与 V_explore：
  ├── 一致 → DAG 正确显式化了用户思路，V_formal = V_explore
  └── 不一致 → DAG 显式化错了（AI 误解了用户思路），以 V_explore 为准，AI 重新提炼
```

**不变量**：V_explore 是用户思路的物化（真值），V_formal 是 DAG 的物化（表达）；不一致 = 表达错了，不是真值错了。定稿的验证标准 = V_formal 是否忠实复现 V_explore。

## 会话与任务统一生命周期（2026-11-29 定稿）

### 一一对应

- **会话 = 任务窗口**——不存在「一个任务多个会话」或「一个会话跨多个任务」。
- 点击一个任务 → 打开一个会话窗口；点击另一个任务 → 打开另一个会话窗口。
- 会话内迭代：分析 → 定稿数据产物 → 应用 → 不满意 → 分析 → 定稿新产物 → ... 直到应用 + 客户确认成功。

### 任务列表与创建（2026-11-29 定稿）

- **任务列表在左面板**——与当前左面板结构一致。
- **创建任务 = 写一句话**（任务目标描述），不预填任何其他字段。
- 点击任务 → 打开对应会话窗口。

### 硬终点

```
会话内迭代（task_run: exploring 期 dry_running → ready/cancelled 交替）
  ↓
DAG 定稿（task 从 exploring → deliverable）
  ↓
task_run: deliverable 期（running → awaiting_confirmation → completed/failed/cancelled）
  ↓
客户确认这次写回成功
  ├── 客户确认成功 → 会话结束 = 任务完成 = 归档（task → archived，不固化成任何「可重复执行模板」实体）
  └── 客户不确认/不满意 → 继续迭代（下一版 task_run 探索 → ...）
```

- 会话有明确终点，**不无限增长**——不存在管理几百轮消息的问题。
- **客户确认成功是某次 task_run 的结果**——task 层只看「DAG 定没定稿、活不活跃、归没归档」，不体现「客户确认」。
- **task 状态机**：`exploring`（DAG 未定稿）→ `deliverable`（DAG 已定稿，可反复真跑）→ `archived`（用户归档）。
- **task_run 状态机**：exploring 期 `dry_running → ready/cancelled`；deliverable 期 `dry_running → awaiting_confirmation → running → completed/failed/cancelled`。
- **「可重复执行」不是实体化的模板**——由「同一 task 内反复发起新的 task_run」实现，不产生 repeatable task 实体。代码里的 `RepeatableTask` 是待重构的旧概念。

### 修改 = 克隆派生，不继续堆旧会话

```
任务完成、封存
  ↓
要修改？→ 克隆任务（从封存的 DAG 派生起点）→ 新会话窗口
```

- 旧会话永远停在「完成那一刻」，只读可翻。
- **克隆带血缘**：新任务记录 `derived_from_task_id`，形成派生链（原生创建为 `None`）。
- 出问题能回溯「这批客户库数据的修改，最早是哪个原始任务发起的」。
