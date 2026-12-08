# 042 本地工作区任务图：多输入变换、脚本文件引用与无 Load 变换图

- 状态：已实施
- 日期：2026-12-08
- 修订：2026-12-08 原则澄清后修订决策一/三/四——图合法性无节点类型配额；数据入图唯一入口为 E 节点；实施时明确上游边的多输入绑定规则
- 相关：ADR-016/040（变换结果与两阶段复核）、ADR-038（变换产物是一等数据集、`TransformInput` 多输入）、ADR-033（变换沙箱）、ADR-028（任务状态机）

## 原则

图的合法性是纯结构属性：无环、边引用真实节点、每个节点自身配置合法。节点类型只是执行语义标签，类型清单是开放词汇，组合没有配额规则——纯 E、纯 T、纯 L 及任意组合都是合法图。执行期安全语义（有 sink 才有写回审批、有变换才有复核门）不上提为图合法性条件。

## 背景与取证

目标：Generate example 生成示例项目时预置完整任务，使用户立即看到 task、DAG 与左面板 scripts。

对现有模型逐段取证后确认，`examples/example01`（本地双 CSV + 两个 XLSX 辅助表 → `scripts/resolve_accounts.py` → result/evidence parquet + inputs manifest + 人工复核）无法在当前 DAG 模型中合法表达：

| 约束 | 位置 | 冲突 |
| --- | --- | --- |
| extract 节点仅支持外部连接（`ConnectorSource::Connector / Mcp`） | `src-tauri/src/workbench/dag.rs` 穷尽匹配 | 示例数据是本地文件 |
| transform 节点单输入（`InputPort::Dataset / Upstream`） | `ledger-types` | 示例是双源匹配，另有两个辅助输入 |
| transform 脚本为内嵌代码字符串（`TransformSpec::Sql / PythonScript`） | 同上 | 示例脚本是一等磁盘资产 |
| finalize 强制至少一个 load 节点，load 写回外部连接的表 | `ledger-workspace/src/dag.rs` `validate_load_nodes_for_finalize` | 示例无外部连接，产物是本地 parquet + 复核 |

旁证：左面板 ScriptsPanel 的 declared 分组读 DAG 内嵌代码，adhoc 分组读 `transform_run` 记录；磁盘脚本文件没有任何展示入口。ADR-038 已让 `transform_run` 支持 `inputs: Vec<TransformInput>`（alias + `DatasetRef`），DAG 节点模型落后于变换域。

## 候选方案

| 方案 | 结论 |
| --- | --- |
| A. 预置 transform 运行记录（不改模型） | 否决：放弃 task/DAG 预置目标，示例仍无任务入口 |
| B. 扩展 DAG 模型（本 ADR） | 采纳 |
| C. 维持素材包现状 | 否决：不满足已拍板目标 |

## 决策一：数据入图唯一入口 E，Extract 来源泛化

数据获取（E）与变换（T）职责分离：所有外部数据——数据库、API、工作区文件——统一经 E 节点入图，T 只消费上游节点产物。依据：Beam/Flink/dbt 均以 Source 为图起点（dbt seeds 也是独立数据源节点）；且只有此形态能表达"本地文件 → L 直接入库"的无 T 图，T 直消方案对此必须伪造恒等 T 节点。

- Extract 节点来源泛化，新增工作区文件源：每文件一个 E 节点，输出 `DatasetRef::ProjectFile`（含 sha256，读取时校验漂移）。
- transform 节点单输入扩展为 `inputs: Vec<TransformInput>`（`{ alias, table: DatasetRef }`），复用 ADR-038 变换域结构。声明顺序先逐一对应该节点的入边，再跟直接引用的一等数据集；上游项在执行时重绑定为本次节点产物，空 `inputs` 表示全部输入由入边在执行期绑定，从而保留外部 Extract 产物尚未哈希定稿时的既有语义。工作区 `ProjectFile` 不允许作为额外直接输入，只能匹配上游本地 E 节点的声明产物；`Upstream` 依赖仍由 edges 表达。

示例图由此为：四个本地 E 节点（billing_accounts、booking_accounts、email_aliases、device_fingerprints）→ 一个四输入 transform 节点，无 load。

## 决策二：`TransformSpec` 新增脚本文件引用

```rust
TransformSpec::PythonScriptFile { path: String, sha256: String }
```

- `path` 为工作区相对路径；finalize 时记录内容 sha256，执行前校验漂移——文件被改则拒绝运行，与输入 manifest 的哈希语义一致（改脚本即新任务或重新 finalize）。
- 沙箱与网络约束沿用 ADR-033，文件引用只是代码的寻址方式变化，不放宽任何执行边界。
- 内嵌 `PythonScript` 变体保留（agent 探索期候选图仍以内嵌代码流转），`ScriptsPanel` 对文件引用变体展示工作区路径并支持打开文件视图。

## 决策三：finalize 无节点类型配额

finalize 只做结构校验（无环、边引用真实节点、输入与边一致）与逐节点配置校验（load 的 plan 完整、transform 输入可解析、本地文件源哈希可校验等），**不再要求任何"必须出现"的节点类型**：

- 纯 E 图：抽取产物即任务产物；纯 T 图：终态为 TransformResult（ADR-038），`requires_review` 时进入 ADR-040 复核门；纯 L 图：restore 场景现有代码已合法，保持不变。
- 执行期语义按图内容自然展开：无 sink 即无写回审批与第二道门，无 transform 即无复核门。
- `load_node_delivery` 的"恰好一个 load"假设仅在有 load 的执行路径生效。

## 决策四：example01 预置任务

scaffold 在落盘数据与脚本之外，向 `ledger.db` 插入任务并冻结 DAG：

- 四个本地 E 节点：各输出一个 `ProjectFile`（scaffold 对嵌入字节计算 sha256）。
- 一个 transform 节点：四输入、`PythonScriptFile { path: "scripts/resolve_accounts.py", sha256 }`、`requires_review = true`，无 load。
- 任务状态 `deliverable`，生成后即可见 task、DAG 与 declared 脚本；用户运行后得到 TransformResult 并进入复核流程，示例的完整语义（ADR-016/038/040）由任务本身承载，README 的"手动登记字段表"随之退场。

## 影响面

- `ledger-types`：Extract 来源泛化（工作区文件源）、transform 多输入、`TransformSpec` 新变体、`TaskGraph::validate` 同步调整；bindings 重新生成。
- `ledger-workspace`：finalize 去类型配额、本地 extract 执行（读文件登记 ProjectFile 数据集）、executor 多输入绑定与无 load 终态、semantic_hash 纳入脚本文件内容。
- `src-tauri`：DAG 投影 DTO（本地 E 节点与脚本文件引用展示）、example scaffold 预置。
- 前端：ScriptsPanel / DAG 面板 / 脚本详情对新节点与脚本变体的展示。
- 行为测试（关键路径，随实现同 PR 交付）：finalize 接受纯 E/纯 T/纯 L 及任意组合、多输入绑定、脚本与本地文件漂移拒绝执行、无 load 运行终态与复核门、本地 E→L 直导入库、scaffold 预置任务可加载可执行。

## 不做

- 本地文件不作为 transform 的直接输入：入图统一经 E，保持词汇单一。
- 不新增本地 load 节点变体：本地产出由 TransformResult 承担。
- 不改变外部连接图的任何既有校验与执行语义。
