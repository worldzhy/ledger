# ADR-047：Dataset Transform 只产出类型化数据集

- 状态：已接受
- 日期：2026-12-10
- 取代：ADR-044 决策二中“即时转换 CSV 写入会话目录”的细节；ADR-046 决策一中 `dataset.transform` 使用 `computePath` 的细节。两项 ADR 的其他决策不变
- 相关：ADR-038（Transform 是一等数据集）、ADR-044（项目存储单源）、ADR-046（工具结果模型投影）

## 背景

`dataset.transform` 已把结果登记为 `TransformRecord`，将最终内容写入统一的 Parquet catalog，并返回可续用的 `DatasetRef::TransformResult`。工具随后又把完整结果回读并写成会话 CSV，使一次字段转换同时产生用户没有要求的文件格式、冗余内容副本和额外的容器路径。

“格式化字段”只规定数据值的转换规则，不规定 CSV、XLSX 或其他交付文件格式。系统不能把内部数据集转换擅自解释为文件导出。

## 决策

1. `dataset.transform` 只产生权威 `TransformRecord`、统一 Parquet 内容和 `DatasetRef::TransformResult`。不再生成会话 CSV，不设置 `artifactPath`，模型结果中也不产生对应的 `computePath`。
2. 工具结果保留行数、列结构、Parquet 字节数、内容哈希和数据集引用。列结构直接读取权威 `TransformRecord.schema`；不再为生成 CSV 回读全部结果行。
3. 界面预览和后续转换继续通过 Transform 记录、内容哈希和 `DatasetRef` 完成。CSV、XLSX 等文件只能由用户显式要求的独立导出动作产生；导出契约不在本次范围内。
4. `connection.preview`、`http.fetch`、`connection.call` 等非 Parquet 会话产物保持不变，其 `computePath` 继续使用可供 `compute.run` 直接消费的容器绝对路径。

## 影响

- 删除 `dataset.transform` 的 CSV 写入、会话路径和全量结果回读，更新工具描述、审批影响说明及相关测试。
- 模型只能续用类型化数据集，不能把它解释为 Generated 文件或会话文件。
- 命名注册表与当前存储设计同步更新；历史消息和既有会话文件不回写，新版本不再产生转换 CSV。
