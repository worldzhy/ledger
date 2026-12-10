# ADR-045：工具类别的数据传输语义

- 状态：已接受
- 日期：2026-12-10
- 相关：ADR-007（工具面与审批语义）、ADR-018（协议契约命名）、ADR-035（工具面命名轴）

## 背景

`ToolCategory::OutboundWrite` 同时用于公网模型请求、非读取型 HTTP 请求和外部动作。公网模型请求只把提示词与上下文传输给外部端点，并不写入或修改模型服务；“出站写入 / Outbound write”把数据流出风险误述为远程写入行为。

同类审计还发现两处本地工具分类与实现不一致：`dataset.diff` 只消费本地输入并写入本地比较结果，却归为 `inboundRead`；`dataset.transform` 会生成 TransformRecord、Parquet 和会话产物，却归为 `localRead`。

## 决策

1. 将 Rust `ToolCategory::OutboundWrite`、线协议值 `outboundWrite` 和国际化键统一重命名为 `OutboundDataTransfer` / `outboundDataTransfer`。中文展示为“数据外发”，英文展示为“Outbound data transfer”。该类别覆盖向外部系统传输数据，以及通过请求触发外部动作；不再暗示必须修改外部资源。
2. 类别按主要行为判定：从外部系统读取数据归为 `inboundRead`；向外部传输数据或触发外部动作归为 `outboundDataTransfer`；只读取既有本地文件归为 `localRead`；创建或修改本地持久化产物归为 `localWrite`；容器内执行代码归为 `execute`。
3. 将 `dataset.diff` 从 `inboundRead` 改为 `localWrite`，将 `dataset.transform` 从 `localRead` 改为 `localWrite`。外部读取后的本地落盘属于次要效果，`connection.preview`、`connection.discover`、`connection.extract` 和读取型 `http.fetch` 仍归为 `inboundRead`。
4. 反序列化时保留对旧值 `outboundWrite` 的只读兼容，但生成契约只暴露新值。已有 SQLite 授权与工具调用审计仍可读取，重新写入时使用新值；授权三元组在重命名前后保持等价。

## 影响

- 更新工具实现、策略与审计测试、TypeScript 类型、国际化字典、JSON Schema 和生成绑定。
- `dataset.diff` 与 `dataset.transform` 的审批及审计分类随主要行为纠正；工具名称、参数、执行结果和产物布局不变。
- 其他类别名称与现有外部读取、容器执行路径不变。
