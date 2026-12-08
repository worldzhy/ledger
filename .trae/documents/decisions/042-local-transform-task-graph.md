# 042 本地工作区任务图：多输入变换、脚本文件引用与无 Load 变换图

- 状态：提案（方向已拍板：扩展 DAG 模型；子决策待审）
- 日期：2026-12-08
- 相关：ADR-016/040（变换结果与两阶段复核）、ADR-038（变换产物是一等数据集、`TransformInput` 多输入）、ADR-033（变换沙箱）、ADR-028（任务状态机）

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

## 决策一：transform 节点多输入，与 ADR-038 对齐

`InputPort` 单输入扩展为 `inputs: Vec<TransformInput>`（`{ alias, dataset: DatasetRef }`），直接复用 ADR-038 变换域的输入结构；`Upstream` 依赖由图的 edges 表达，上游节点输出作为输入项绑定。`DatasetRef::ProjectFile` 已是合法数据集引用，本地 CSV/XLSX 由此进入图，**不新增本地 extract 变体**——extract 语义保持"从外部连接抽取"，不为本地文件伪造节点类型。

示例图由此只需一个 transform 节点：inputs = billing_accounts、booking_accounts、email_aliases、device_fingerprints 四个 `ProjectFile`（含 sha256）。

## 决策二：`TransformSpec` 新增脚本文件引用

```rust
TransformSpec::PythonScriptFile { path: String, sha256: String }
```

- `path` 为工作区相对路径；finalize 时记录内容 sha256，执行前校验漂移——文件被改则拒绝运行，与输入 manifest 的哈希语义一致（改脚本即新任务或重新 finalize）。
- 沙箱与网络约束沿用 ADR-033，文件引用只是代码的寻址方式变化，不放宽任何执行边界。
- 内嵌 `PythonScript` 变体保留（agent 探索期候选图仍以内嵌代码流转），`ScriptsPanel` 对文件引用变体展示工作区路径并支持打开文件视图。

## 决策三：无 Load 变换图合法化

finalize 的结构校验从"至少一个 load 节点"改为"至少一个产出节点"：

- 含 load 的图维持现有全部校验与执行语义（外部写回、第二道门、对账）。
- 无 load 的纯变换图：终态为 transform 节点产物登记为 `DatasetRef::TransformResult`（ADR-038），`requires_review` 时进入 ADR-040 两阶段复核门；无 sink 即无写回审批，task_run 以变换完成（含复核门）为终态。
- `load_node_delivery` 的"恰好一个 load"假设仅在有 load 的执行路径生效，不影响纯变换图。

## 决策四：example01 预置任务

scaffold 在落盘数据与脚本之外，向 `ledger.db` 插入任务并冻结 DAG：

- 单个 transform 节点：四个 `ProjectFile` 输入（scaffold 对嵌入字节计算 sha256）、`PythonScriptFile { path: "scripts/resolve_accounts.py", sha256 }`、`requires_review = true`。
- 任务状态 `deliverable`，生成后即可见 task、单节点 DAG 与 declared 脚本；用户运行后得到 TransformResult 并进入复核流程，示例的完整语义（ADR-016/038/040）由任务本身承载，README 的"手动登记字段表"随之退场。

## 影响面

- `ledger-types`：`InputPort` → 多输入、`TransformSpec` 新变体、`TaskGraph::validate` 同步调整；bindings 重新生成。
- `ledger-workspace`：finalize 校验、executor 多输入绑定与无 load 终态、semantic_hash 纳入脚本文件内容。
- `src-tauri`：DAG 投影 DTO（脚本文件引用展示）、example scaffold 预置。
- 前端：ScriptsPanel / DAG 面板 / 脚本详情对文件引用变体的展示。
- 行为测试（关键路径，随实现同 PR 交付）：finalize 接受纯变换图与多输入、脚本文件漂移拒绝执行、无 load 运行终态与复核门、scaffold 预置任务可加载可执行。

## 不做

- 不新增本地 load 节点变体：本地产出由 TransformResult 承担。
- 不改变外部连接图的任何既有校验与执行语义。
- 不为本地文件新增 extract 节点类型。
