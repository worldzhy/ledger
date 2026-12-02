# 014 事件、聚合与审计记录

- 状态：已接受
- 日期：2026-11-24
- 相关：ADR-011、ADR-012、ADR-013

## 背景

`RunRecord` 是容器执行记录，`Extraction` 是数据事件，`Diff` 是分析结果。曾考虑用一个统一的 `RunRecord` 承载三者，但数据事件会因此依赖可归档的执行记录，违反 ADR-011 决策二；用父类型或标签联合同样会掩盖三者的生命周期差异。

## 决策一：三个独立聚合

| 聚合 | 是什么 | 产出 | 生命周期 | 可重算 |
| --- | --- | --- | --- | --- |
| `RunRecord` | 执行事件 | 日志、工件、退出码、快照 | 可归档 | 是 |
| `Extraction` | 数据事件 | 不可变批次、schema、水位 | 长于运行记录 | 否，重跑产生新批次 |
| `Diff` | 分析结果 | 差异结果或失败记录、两侧输入引用 | 独立保留 | 是，由输入重算 |

- 不设共同父类型，不使用标签联合。
- 跨聚合只通过 id 引用，不共享生命周期。

## 决策二：发起者与重试来源分开

记录共享一个发起者值对象与一个可选的重试引用，不再使用 `Provenance`：

```text
Initiator =
  agent { sessionId, toolCallId }
  manual

RecordRef = { kind: extraction | diff, id }

每条记录持有：
  initiatedBy: Initiator
  retryOf?: RecordRef
  runId?: string
  startedAt: timestamp
  finishedAt: timestamp
```

- `agent`：`sessionId` 与 `toolCallId` 必填；缺少任一项的抽取或 diff 不写入记录。
- `manual`：不强制额外标识。
- `retryOf`：可选，指向此前的一条抽取记录或 diff 记录；`kind` 必须与被重试的记录类型一致。
- `retryOf` 与 `initiatedBy` 正交：重试同样记录是谁发起的，不再用 `trigger = retry` 覆盖发起者。
- `runId` 可选，仅当该操作在容器运行中被触发；人工 diff 不创建 `RunRecord`，该字段为空。
- `Source` 专指数据输入（`Resource`、`DatasetRef`），不进入 `Initiator`。
- `Initiator` 由 `RunRecord`、`ExtractionRecord`、`DiffRecord` 共享；`retryOf` 只用于抽取与 diff。
- `ExtractionRecord` 与 `DiffRecord` 都持有 `status`；具体状态枚举由 ADR-011 与 ADR-013 定义。`DiffRecord` 失败时另带 `errorCode`，不写结果字段。

## 决策三：运行历史是投影

- Activity 视图按 `startedAt` 合并三类记录，只在读取时生成，不落统一表。
- 每类记录自己的 id 是权威身份，不引入公共 `runId`。
- 保留期限各自独立：`RunRecord` 可归档；`Extraction` 与 `Diff` 按各自保留策略处理。
- 引用完整性统一检查：清理抽取批次、查询结果或工作区文件前，必须检查 DiffRecord 引用；被引用期间禁止清理，引用解除后才按保留策略处理。

## 决策四：输入必须内容固定

- `ExtractionBatch` 天然不可变，直接以 `extractionId` 引用。
- `WorkspaceFile` 必须记录 `sha256`；执行前校验，内容变化报 `INPUT_CHANGED`。
- `QueryResult` 必须先物化为不可变结果文件，再作为输入引用。
- `Dataset` 不作为 diff 输入；执行前解析为具体 `extractionId` 并写入记录。

## 被否方案

| 方案 | 否决理由 |
| --- | --- |
| 统一 `RunRecord`（标签联合） | 数据事件依赖可归档记录，违反 ADR-011 决策二 |
| `OperationRecord` 父类型 | 多一层结构，没有新增语义 |
| 统一 `Provenance` 容器 | 把发起者、重试与时间捆在一起，重试会覆盖发起者；名字与数据来源混淆 |
| 不记录 manual 操作 | 无法追溯，也不满足零容忍三件套 |
| 允许删除被引用输入 | DiffRecord 保留但无法复算，违反可追溯 |
| 内嵌输入快照 | 同一份数据出现多个物理位置，违反 ADR-011 决策六 |

## 影响

- `ledger-core` 新增 `Initiator` 与 `RecordRef`，删除 `Provenance`；三类记录共享 `Initiator`，抽取与 diff 记录持有 `retryOf` 与 `status`。
- 界面新增 Activity 视图，合并三个数据源，不新增存储。
- 错误码新增 `INPUT_CHANGED`。
- 清理流程增加跨聚合引用检查；被 DiffRecord 引用的输入在引用解除前不可清理。
- `RunRecord` 保持容器语义，不扩宽为通用记录。
