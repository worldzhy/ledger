# ADR-046：工具结果的界面产物与模型投影分离

- 状态：已接受
- 日期：2026-12-10
- 相关：ADR-007（工具协议）、ADR-008（上下文与数据出口）、ADR-038（变换产物是一等数据集）

## 背景

`ToolResult.artifactPath` 同时用于界面打开产物和模型工具响应。会话把整个 `ToolResult` 序列化给模型后，`.ledger` 会话产物路径看起来与 `project.read` 的 Generated 逻辑路径没有区别；模型因此尝试读取受保护目录，失败后又重复等价查询。提示词只能缓解，不能消除协议中的错误可选项。

## 决策一：持久化结果与模型投影分开

- `ToolResult` 继续完整保存界面、审计所需的 `artifactPath`，现有产物布局和界面行为不变。
- 会话创建工具消息时生成单独的模型投影。只有 `project.write` 的 Generated 逻辑路径保留为 `artifactPath`；其他工具的产物路径不以 `artifactPath` 暴露。
- 项目相对且位于 `.ledger/` 下的产物在模型投影中记为 `computePath`。它只能作为 `compute.run` 命令中的本地输入，不能传给 `project.read`。模型仍只获得有界文本、状态、行列元数据和哈希，不因此获得原始数据行。

## 决策二：可续用数据集返回类型化引用

- `ToolResult` 增加可选 `dataset: DatasetRef`，用于可以直接进入后续数据处理的本地已提交数据。
- `dataset.transform` 成功后返回 `DatasetRef::TransformResult { transformId, semanticHash }`。后续 `dataset.transform` 的 `inputs[].table` 和定稿 DAG 可直接使用该值，不需要读取 CSV 或猜测物理路径。
- `connection.extract` 同样返回既有的 `DatasetRef::ExtractionBatch`；已有 `text` 摘要暂时保留，避免无关协议迁移。

## 决策三：不为探针和 HTTP 响应伪造数据集

- `connection.preview` 不产生 TransformRecord，仍只返回行列元数据及 `computePath`；需要本地处理时通过 `compute.run` 消费。
- `http.fetch` 返回状态、字节数、哈希及 `computePath`；响应正文不自动进入模型上下文。
- `connection.call` 保留既有有界文本；完整归档通过 `computePath` 供本地处理，不在文本摘要中重复暴露界面产物路径。
- 本决策不改变 ADR-008 的数据出口：不放开 `.ledger` 文本读取，不把查询行或 HTTP 正文默认回传模型。

## 被否方案

| 方案 | 否决理由 |
| --- | --- |
| 仅增加提示词禁令 | 错误路径仍出现在模型输入中，无法从协议上阻止重复读取 |
| 允许 `project.read` 读取 `.ledger` 产物 | 扩大原始数据出口，违背 ADR-008 |
| 从所有界面和审计结果删除 `artifactPath` | 破坏产物打开与审计能力，且误删 `project.write` 的合法 Generated 路径 |
| 给 preview/http 响应自动登记数据集 | 改变工具语义和持久化边界，超出本次协议修复 |

## 影响

- 新增模型投影行为测试，覆盖受保护产物、Generated 路径和 TransformResult 续用。
- 更新工具描述、系统提示、TypeScript 绑定与 JSON Schema。
- 已持久化的历史消息不回写；新工具消息使用新投影。
