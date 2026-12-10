# ADR-048：TransformScript 定义与执行分离

- 状态：已接受
- 日期：2026-12-11
- 相关：ADR-033（Transform 沙箱执行）、ADR-038（Transform 是一等数据集）、ADR-044（项目存储单源）、ADR-047（Dataset Transform 只产出类型化数据集）

## 背景

非任务会话中的字段清洗需要先形成可检查的转换定义，再由用户决定是否执行。现有 `script.write` 只登记匿名 Python 内容，`dataset.transform` 则直接接收 SQL 文本并立即执行；两者没有共同的脚本身份，也无法让界面在执行前展示一份确定的完整源码。

脚本和结果又都以 `adhoc` 为主要显示名，用户无法区分多次转换。若改用 Generated 的可变逻辑路径保存待执行脚本，审批后同一位置的内容可能变化，审批便不再绑定实际执行的源码。

## 决策

1. 新增独立 `TransformScript` 定义，字段为 `scriptId`、`name`、`language`、`scriptHash`、`createdAt`。它表示一份待执行或已执行的不可变转换定义，不是执行状态机，不给 `TransformRecord` 增加 draft 状态。
2. `script.write` 接收 `name`、`language`、`source`。`language` 支持 `sql` 与 `python`，名称必须是有意义的短标识，例如 `format-phone-us`；`adhoc` 只保留为 `TransformKind`，不再作为临时转换的显示名。
3. 脚本源码写入 `.ledger/scripts/<scriptHash>.sql` 或 `.ledger/scripts/<scriptHash>.py`，SQLite 保存内容版本和 `TransformScript` 命名定义。相同源码复用内容版本，但每次 `script.write` 创建独立的 `scriptId`，使名称和创建时间属于定义而非内容。DAG 继续通过 `scriptHash` 引用 Python 内容版本。
4. `script.write` 是免审批的定义写入。工具结果返回完整 `TransformScript` 元数据；会话将其显示为可点击脚本卡片，用户点击后在右侧 inspector 查看从不可变内容存储读取的完整源码。写脚本和预览都不触发执行审批。
5. `dataset.transform` 的输入改为 `scriptId`、`inputs`、`maxRows`，不再接收内联 SQL。准备审批时解析定义并校验输入，审批请求哈希绑定 `scriptId`、`scriptHash`、`inputs` 和 `maxRows`；执行时重新按 `scriptId` 读取同一定义并校验内容哈希。
6. SQL 与 Python 在同一工作区入口产生 `TransformRecord`、统一内容寻址 Parquet 和 `DatasetRef::TransformResult`。SQL 使用现有只读 DuckDB 查询链路；Python 必须复用 ADR-033 的沙箱 `TransformRunner`，只挂载声明输入和独立工作目录，不在可信宿主进程中运行 Agent 源码。
7. 临时 `TransformRecord.name` 使用对应 `TransformScript.name`，`implementation` 和 `scriptHash` 固定为所执行定义的源码及哈希。Python 与 SQL 都遵守 `maxRows`；Python 输出超过上限时在登记前截断，结果元数据以最终 Parquet 为准。
8. 执行结果仍只包含 ADR-047 规定的类型化数据集及元数据，不生成 CSV 或其他用户未要求的文件。

## 影响

- `script` 内容表扩展 SQL 语言与按语言寻址；新增 `transform_script` 定义表及只读 IPC 投影，数据库按未上线阶段策略提升 schema 版本并重建。
- 工作区即时转换入口统一接收不可变脚本定义和源码；Tauri 组合根向工具注册表注入与 DAG 相同的沙箱执行器。
- 前端 `ScriptSelection` 增加执行前定义来源，`ToolCallBlock` 的 `script.write` 成功结果成为脚本卡片，右侧 `ScriptDetail` 复用完整源码预览能力。
- 工具 schema、系统提示、命名注册表、当前存储设计、Rust/TypeScript 生成绑定和行为测试同步更新。
