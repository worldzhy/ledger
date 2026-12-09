# ADR-043：Task Markdown 描述与 DAG 确认版本

- 状态：已接受
- 日期：2026-12-09
- 相关：ADR-028（任务方向与状态机）、ADR-029（SQLite 元数据存储）、ADR-042（本地变换任务图）

## 背景

Task 需要同时表达任务意图、执行定义和执行资源。现有模型只持久化 DAG，右侧 Inspector 也将 Task 等同于 DAG 视图，导致目标、范围、约束和验收标准只能散落在对话中。描述由用户和 Agent 共同维护后，还必须解决并发编辑覆盖、描述与既有 DAG 确认不一致，以及运行期间修改定义的问题。

## 决策一：描述是 Task 意图的唯一真源

每个 Task 持有完整 Markdown 描述。用户与 Agent 修改同一份当前文档，不另建自动摘要或聊天附录。描述承载目标、范围、约束、验收标准与未决问题；运行日志、临时讨论、DAG 节点和资源清单不进入描述。

右侧 DAG 页签改为 Task 页签，内部提供描述、DAG、资源三个视图。DAG 表达执行定义，资源继续从 DAG 派生。

## 决策二：描述版本同时承担乐观锁与 DAG 确认失效

Task 增加 `description_revision` 和可空的 `dag_description_revision`。所有描述写入携带期望版本，通过 compare-and-set 防止用户与 Agent 相互覆盖。相同文本保存是无操作。

任何实际文本变化都递增描述版本；已有 DAG 的任务回到 `exploring`，但保留旧 DAG 和确认版本供查看。系统不尝试区分文字修改与语义修改。可运行状态必须同时满足：

- 任务为 `deliverable`；
- 存储 DAG 存在；
- `dag_description_revision` 等于当前 `description_revision`。

`task.finalize` 在期望描述版本仍有效时写入 DAG 和确认版本。独立再确认入口只允许确认当前存储 DAG，不修改图。通用状态更新命令不能直接进入 `deliverable`。

## 决策三：已开始的运行继续使用原 DAG

描述更新不影响已经开始的 Task Run，但使新运行和预览在重新确认前不可启动。分步运行继续读取存储 DAG。

存在运行中、等待确认或可恢复失败的 Task Run 时，禁止替换为不同 DAG；允许重新确认相同 DAG，既有预览与审批依据继续有效。可恢复失败的预览必须可以显式取消，以便后续换图。

## 决策四：Agent 自动更新不引入逐次审批

Agent 通过 `task.update_description` 更新当前会话绑定的 Task，任务身份从既有 `task.provenance.sessionId` 解析，模型不能指定任意任务。描述更新不生成审批卡片，但保留版本校验、任务绑定校验、审计和工具完成事件。

系统提示在每轮提供当前完整描述及版本。描述最多 16,000 个 Unicode 字符；用户、Agent 和创建入口共享显式校验，超限返回 `INVALID_REQUEST`，不静默截断唯一真源。Agent 只在已确认事实变化时更新，不隐式修改 DAG，不用旧版本覆盖用户编辑。

## 影响

- SQLite `task` 表增加描述与版本字段，开发阶段 schema version 升级并重建；`task_run` 不增加描述版本列。
- 新增描述更新和 DAG 再确认 IPC；TypeScript 绑定与 JSON Schema 重新生成。
- 运行、预览、审批、恢复任务与示例项目统一遵守新的可运行条件。
- 前端增加安全 Markdown 渲染、显式编辑保存、冲突保留草稿和 Task 三视图。
