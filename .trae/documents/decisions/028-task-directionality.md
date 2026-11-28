# 028 任务单向性：执行任务与还原任务是两种独立 task

- 状态：已采纳
- 日期：2026-11-29
- **supersedes：ADR-027**（027 把回滚当成 write_back 的 mode 变体与 execute 的影子，本 ADR 推翻该模型）
- 相关：ADR-019（回滚分档与两道闸门）、ADR-023（编排归位）、ADR-006（运行留痕）
- 依据：2026-11-29 用户四次澄清拍板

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
├── Kind: WriteBack / Restore / ...   // 对客户库的真实操作种类
├── Analysis（只读探索活动：读客户库、写脚本、试算，产出物料）
└── Run（真实执行留痕）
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
| Task 的种类 | **`TaskKind`** | 仓内枚举一律用 `Kind` 后缀（9 个既有先例），不用 `Type` |
| TaskKind 取值 | `WriteBack` / `Restore` / 未来扩展 | 平级独立，不叫 execute；Analysis 不是 TaskKind |
| Analysis | Task 下的只读探索活动 | 不是与 Task 平级的功能区；连接器访问天然只读 |
| `write_back` 命名空间 | 保留不动 | 语义精确：取出客户数据→处理→写回原表 |
| restore task | 另起 `restore` 命名空间（`RestorePlan` / `RestoreRecord` / `data.restore`） | 独立 task，非 write_back 的 mode |

### 旧概念作废清单

| 旧 | 处置 |
| --- | --- |
| `RunKind` 枚举（`Analysis` / `WriteBack`） | **作废**——run 不带 kind；`Analysis` 升格为 Task 下探索活动，`WriteBack` 收进 `TaskKind::WriteBack` |
| 连接器 fail-closed 旧判定（`run_kind != WriteBack` 即拒开可写连接） | 改为「请求所属 Task 的 TaskKind 是写操作种类（WriteBack/Restore）才开可写连接；Analysis 活动天然只读」 |
| `WriteBackMode::Rollback` 枚举变体 | 删除——restore 是独立 task |
| `WriteBackRecord.is_rollback` / `rolls_back_run_id` | 删除——restore 独立留痕，不强制血缘 |
| `data.write_back` 的 `mode=rollback` 分支 | 删除——另起独立 `data.restore` tool |
| `finalize_rollback` 复用 forward.plan | 重写为「读还原点 → 还原目标库」 |
| `read_last_record` 强制「必须有 forward record」 | 删除前置依赖——restore 可独立存在 |

**命名收敛结论**：write_back 这套既有命名基本不动；重构工作量 = 删错加的 mode 变体/血缘字段 + 新建 restore 独立命名空间 + RunKind 作废改由 TaskKind 授权可写，不是全仓重命名。

## Analysis / Apply 建模（2026-11-29 定稿）

### 业务词对齐

Analysis 与 Apply 是同一业务轴上的一对活动：

| 活动 | 业务定义 | 输入 → 输出 |
| --- | --- | --- |
| **Analysis**（多次） | 只读探索：用脚本或其他形式把客户库数据**处理成一个「数据版本」** | 客户库数据 → 数据版本 Vn |
| **Apply**（多次） | 把某个数据版本**作用到客户系统** | 数据版本 Vn → 写回客户库 |

- `run`（RunRecord）保留为内部容器执行留痕（agent 黑盒），不与业务活动并列；Analysis / Apply 是用户可见的业务事件。

### 交接物：数据版本

- 数据版本是 Analysis 与 Apply 之间的**正式交接物**：有版本身份、内容哈希、血缘（来自哪次 Analysis）。
- Apply 引用「哪个版本」，不引用「哪次 Analysis」。

### 「一次 Analysis」的建模

- **动作流**（读库/写脚本/试算/废弃）复用既有 `AgentEvent` 会话事件，是探索过程，**不要求可复现**。
- **废弃动作**：不进入可复现流程，不固化——试错是过程噪音。
- **边界**：「一次 Analysis」= 从开始探索到定稿某个数据版本；定稿产出的数据版本 Vn 即该 Analysis 单元的身份。
- **迭代循环**：Analysis→产出版本 V1 → Apply 作用 V1 → 不满意 → Analysis→产出版本 V2 → Apply 作用 V2 → ...
- **物料血缘**：Apply N → 引用版本 Vn → Vn 来自 Analysis M。

### 定稿脚本集合如何形成（2026-11-29 定稿）

**形态**：定稿脚本集合 = 一条「客户库数据 → 数据版本」的**有效链路（DAG，可带分叉与汇合）**。
- 节点 = 一个数据转换 + 绑定脚本；边 = 数据依赖（某节点输出喂给下游节点）。
- 废弃动作天然出局——它不在「客户库 → Vn」这条生效链上。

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

## 会话与任务统一生命周期（2026-11-29 定稿）

### 一一对应

- **会话 = 任务窗口**——不存在「一个任务多个会话」或「一个会话跨多个任务」。
- 点击一个任务 → 打开一个会话窗口；点击另一个任务 → 打开另一个会话窗口。
- 会话内迭代：分析 → 定稿 V1 → 应用 V1 → 不满意 → 分析 → 定稿 V2 → ... 直到应用 Vn + 客户确认成功。

### 硬终点

```
会话内迭代（Analysis/Apply 交替）
  ↓
最后一次 Apply 成功 + 客户确认结果成功
  ↓
会话结束 = 任务完成 = 封存
  （只读可翻，不再接收新消息）
```

- 会话有明确终点，**不无限增长**——不存在管理几百轮消息的问题。

### 修改 = 克隆派生，不继续堆旧会话

```
任务完成、封存
  ↓
要修改？→ 克隆任务（从封存的 DAG 派生起点）→ 新会话窗口
```

- 旧会话永远停在「完成那一刻」，只读可翻。
- **克隆带血缘**：新任务记录 `derived_from_task_id`，形成派生链（原生创建为 `None`）。
- 出问题能回溯「这批客户库数据的修改，最早是哪个原始任务发起的」。
