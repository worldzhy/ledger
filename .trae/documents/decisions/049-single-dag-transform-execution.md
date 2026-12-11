# ADR-049：转换执行收敛为唯一 DAG 链路

- 状态：已接受
- 日期：2026-12-11
- 取代：ADR-048 决策三中非任务会话通过 `dataset.transform` 即时执行的部分；ADR-048 的不可变 TransformScript、完整源码预览与内容哈希决策继续有效
- 关联：ADR-033、ADR-038、ADR-047、ADR-048

## 背景

ADR-048 让 SQL/Python 先形成不可变 TransformScript，但保留了非任务会话的 `dataset.transform` 即时执行入口。它与任务 DAG executor 分别组装输入、运行沙箱并登记 TransformRecord，形成两条转换执行链路。即时执行并不是另一种用户操作：生成脚本、确认输入、执行并得到 DatasetRef，本身就是一个单节点 DAG。保留 Adhoc 旁路会使审批依据、任务归属、预览和重放语义持续分叉。

## 决策

1. 所有 SQL/Python 转换都通过任务 DAG 执行。一个转换也是合法 DAG，不要求为了执行单个转换增加 Load 节点。`dataset.schema` 仍是只读结构检查，不属于转换执行。
2. Transform 节点只保存 `TransformSpec::Script { scriptId }` 与输入 DatasetRef。节点不得内联 SQL，也不得只保存 Python scriptHash。保存候选 DAG 时解析 scriptId、校验不可变源码与哈希；`dagHash` 因覆盖节点、输入和脚本引用而固定执行定义。
3. 唯一交互链路为：`dataset.schema` 检查结构 → `script.write` 写脚本 → `task.update_dag` 保存候选节点 → 会话或右侧 inspector 预览完整源码和输入 → 用户确认并冻结 DAG → 创建独立 TaskRun → 现有 DAG TransformExecutor 在 SQL/Python 沙箱执行 → 登记 Declared TransformRecord、统一 Parquet 与 DatasetRef。
4. 执行审批必须绑定冻结 `dagHash` 与执行参数。候选 DAG 的保存不需要执行审批；冻结与执行是不同领域动作，界面可以连续呈现，但不得省略 TaskRun。
5. Declared TransformRecord 必须明确关联 `taskId`、`taskRunId`、`nodeId`，不得以 `kind` 加若干可空字段表达可能非法的组合。下游只通过 DatasetRef 形成依赖。
6. 删除公开 `dataset.transform` 工具、对应 IPC 和 `workspace::query` Adhoc 执行路径。手动 SQL 工作台先登记 TransformScript，再创建、冻结并执行同样的单节点 DAG，不保留宿主 DuckDB 或独立 IPC 转换旁路。
7. 保留 TransformScript 文件存储、脚本卡片与右侧源码预览、DatasetRef/Parquet catalog、TransformRunner 沙箱等通用能力；不从已删除的即时路径反向提炼第二执行器。

## 后果

- 非任务会话不能再即时物化转换；需要先建立任务上下文。脚本定义和数据集结构检查仍可在执行前完成。
- 新执行只产生带完整任务、运行和节点归属的 TransformRecord。当前开发期数据库按既有策略在 schema version 变化时重建，不承诺迁移旧 Adhoc 行；历史记录不构成保留运行时旁路的理由。
- 候选图修改会使旧 `dagHash` 与旧确认失效；TaskRun 继续绑定其创建时的冻结图。
- 测试必须覆盖单节点 SQL 与 Python DAG、TaskRun/TransformRecord 归属、下游 DatasetRef，以及公开工具与 IPC 中不存在即时转换入口。
